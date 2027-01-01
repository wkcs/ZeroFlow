import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import yaml from "js-yaml";
import {
  Background,
  BackgroundVariant,
  ControlButton,
  Controls,
  ReactFlow,
  useEdgesState,
  useNodesState,
  type Edge,
  type Node,
  type ReactFlowInstance,
} from "@xyflow/react";
import {
  Activity,
  Bot,
  Copy,
  CornerUpLeft,
  Crosshair,
  FastForward,
  FoldVertical,
  FolderTree,
  GitBranch,
  GitFork,
  History,
  ImageDown,
  Layers,
  Loader2,
  Lock,
  Maximize2,
  Pencil,
  Plus,
  RotateCcw,
  Save,
  Square,
  UnfoldVertical,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { useTheme } from "../../theme/ThemeProvider";
import { exportFlowCanvasImage } from "../../utils/canvasImageExport";
import { attachContextMenu, copyTextWithFeedback } from "../context-menu";
import type {
  AgentProfile,
  AgentSessionRecord,
  ApprovalRecord,
  ApprovalVerdict,
  EdgeRecord,
  GraphPatchTx,
  NodeKind,
  NodeOverrideInput,
  NodeRecord,
  OutputPortSpec,
  RuntimeView,
} from "../../types";
import {
  resolveFlowEdgeMarkerToneFromColor,
  resolveFlowEdgeMarkerUrl,
} from "../studio/FlowEdgeMarkerDefs";
import { EffectiveConfigWaterfall } from "../config/EffectiveConfigWaterfall";
import {
  Badge,
  Button,
  Card,
  Field,
  Input,
  Modal,
  Select,
  StatusBadge,
  Textarea,
  resolveNodeDisplayStatus,
  toast,
} from "../ui";
import {
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../studio/StudioFlowEdge";
import { CanvasFloatingControls } from "../studio/canvas/CanvasFloatingControls";
import {
  assignBackEdgeLanes,
  buildFallbackEdgeRoute,
  computeFocusSets,
  midpointOfPolyline,
  resolveEdgeLabelPositions,
} from "../studio/canvas/edgeRouter";
import { computeElkLayout } from "../studio/canvas/elkLayout";
import type {
  EdgeRoute,
  LayoutDirection,
  NodeRect,
  Point,
} from "../studio/canvas/types";
import {
  computeStudioLayout,
  computeNodeCardWidth,
  estimateStudioNodeSize,
  type LayoutEdgeInput,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../studio/studioLayout";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  DEFAULT_WORKER_AGENT,
  defaultOutputsForKind,
  ensureScopeControlNodes,
  inferNodeKind,
  normalizeAgentId,
  resolveAgentProfile,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "../studio/studioModel";
import {
  COMPOUND_HEADER_HEIGHT,
  COMPOUND_PAD_BOTTOM,
  COMPOUND_PAD_TOP,
  COMPOUND_PAD_X,
  CompoundGroupNode,
  type CompoundGroupNodeData,
} from "./CompoundGroupNode";
import {
  FlowTopologyNode,
  TOPO_CONTROL_SIZE,
  TOPO_NODE_BASE_WIDTH,
  TOPO_NODE_HEIGHT,
  type FlowTopologyNodeData,
} from "./FlowTopologyNode";
import { GhostPlanGateEditor } from "./GhostPlanGateEditor";

// 与 xyflow.css 中 .zf-topo-control-node 的实际渲染尺寸对齐（168x36），避免 TB/LR 端口偏移
const TOPO_CONTROL_ACTUAL_SIZE: NodeDimensions = {
  width: Math.max(TOPO_CONTROL_SIZE.width, 168),
  height: Math.max(TOPO_CONTROL_SIZE.height, 36),
};

interface TopoElkLayoutBundle {
  positions: Record<string, Point>;
  edgeRoutes: Record<string, EdgeRoute>;
  inlineChildPositions: Record<string, Record<string, Point>>;
  inlineSizes: Record<string, NodeDimensions>;
}

/** 计算拓扑边端口近似锚点（用于回边分轨与标签防碰撞）。 */
function computeTopoEdgeEndpoints(
  edge: EdgeRecord,
  srcNode: NodeRecord,
  rectMap: Map<string, NodeRect>,
  direction: LayoutDirection
): { sourcePos: Point; targetPos: Point } | null {
  const srcRect = rectMap.get(edge.source_key);
  const tgtRect = rectMap.get(edge.target_key);
  if (!srcRect || !tgtRect) return null;
  const outputs = resolveOutputs(srcNode);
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

/** 原位切换边的焦点/弱化类名，保留原有状态类名（如 zf-edge-active is-active）。 */
function applyEdgeFocusClasses(
  baseClass: string,
  focused: boolean,
  dimmed: boolean
): string {
  const tokens = baseClass
    .split(/\s+/)
    .filter((t) => t && t !== "is-focused" && t !== "is-dimmed");
  if (focused) tokens.push("is-focused");
  if (dimmed) tokens.push("is-dimmed");
  return tokens.join(" ");
}

/** 计算展开复合子图内部子节点相对坐标及容器包围盒尺寸。 */
function normalizeInlineGroupLayout(
  groupNode: NodeRecord,
  children: NodeRecord[],
  rawChildPos: Record<string, Point>,
  direction: LayoutDirection
): { childPositions: Record<string, Point>; size: NodeDimensions } {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const c of children) {
    const p = rawChildPos[c.node_key] ?? { x: 0, y: 0 };
    const est = estimateStudioNodeSize(
      {
        id: c.node_key,
        order: 0,
        kind: normalizeKind(c.kind),
        outputs: resolveOutputs(c),
        dynamic: c.is_dynamic,
      },
      {
        cardWidth: TOPO_NODE_BASE_WIDTH,
        cardHeight: TOPO_NODE_HEIGHT,
        controlSize: TOPO_CONTROL_ACTUAL_SIZE,
        direction,
      }
    );
    minX = Math.min(minX, p.x);
    minY = Math.min(minY, p.y);
    maxX = Math.max(maxX, p.x + est.width);
    maxY = Math.max(maxY, p.y + est.height);
  }
  if (!Number.isFinite(minX)) {
    minX = 0;
    minY = 0;
    maxX = TOPO_NODE_BASE_WIDTH;
    maxY = TOPO_NODE_HEIGHT;
  }

  const childPositions: Record<string, Point> = {};
  for (const c of children) {
    const p = rawChildPos[c.node_key] ?? { x: 0, y: 0 };
    childPositions[c.node_key] = {
      x: Math.round(p.x - minX + COMPOUND_PAD_X),
      y: Math.round(p.y - minY + COMPOUND_HEADER_HEIGHT + COMPOUND_PAD_TOP),
    };
  }

  // LR 模式下右侧为竖排出口端口栏，预留宽度与端口高度避免子节点压住出口句柄
  const extraRightPad = direction === "LR" ? 96 : 0;
  const minPortsHeight =
    direction === "LR"
      ? COMPOUND_HEADER_HEIGHT + Math.max(1, resolveOutputs(groupNode).length) * 32 + 16
      : 0;
  const groupW = Math.max(
    360,
    Math.round(maxX - minX + COMPOUND_PAD_X * 2 + extraRightPad)
  );
  const groupH = Math.max(
    180,
    minPortsHeight,
    Math.round(
      maxY - minY + COMPOUND_HEADER_HEIGHT + COMPOUND_PAD_TOP + COMPOUND_PAD_BOTTOM
    )
  );
  return { childPositions, size: { width: groupW, height: groupH } };
}

type TopoRfNode =
  | Node<FlowTopologyNodeData, "flowNode">
  | Node<CompoundGroupNodeData, "compoundGroup">;

const NODE_TYPES = {
  flowNode: FlowTopologyNode,
  compoundGroup: CompoundGroupNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

interface Props {
  workspaceId?: string | null;
  flowId: string;
  flowStatus: string;
  workflowYaml?: string;
  nodes: NodeRecord[];
  edges: EdgeRecord[];
  selectedNodeKey: string | null;
  activeNodeKeys?: string[];
  agentSessions?: AgentSessionRecord[];
  agents?: AgentProfile[];
  packageAgents?: AgentProfile[];
  runtimeConfigs?: RuntimeView[];
  defaultRuntime?: string | null;
  pendingApprovals?: ApprovalRecord[];
  scopeKey?: string | null;
  visible?: boolean;
  onScopeChange?: (scopeKey: string | null) => void;
  onSelectNode: (nodeKey: string) => void;
  onHighlightNode?: (nodeKey: string) => void;
  onViewOrchestratorTrace?: (nodeKey: string) => void;
  onInterruptNode?: (nodeKey: string) => void;
  onExpandDynamicNode?: (nodeKey: string) => Promise<void> | void;
  onUpdateNodeAgent?: (nodeKey: string, agentId: string | null) => Promise<void> | void;
  onUpdateNodeOverrides?: (
    nodeKey: string,
    patch: Omit<NodeOverrideInput, "workspace_id" | "flow_id" | "node_key">
  ) => Promise<void> | void;
  onSubmitApproval?: (approvalId: string, verdict: ApprovalVerdict) => Promise<void>;
  onApplyGraphPatch?: (patch: GraphPatchTx) => Promise<void>;
  onForkFromNode?: (
    nodeKey: string,
    overrides: {
      override_agent?: string | null;
      override_runtime?: string | null;
      override_model?: string | null;
      override_prompt_brief?: string | null;
    }
  ) => Promise<void>;
  onEditAgent?: (agent: AgentProfile | null, mode: "edit" | "create" | "clone") => void;
  onOpenSettings?: () => void;
}

const TERMINAL_FLOW_STATUSES = new Set([
  "completed",
  "archived",
  "failed",
  "cancelled",
]);

const LIVE_BUSY_NODE_STATUSES = new Set(["expanding", "verifying"]);

const MANUAL_EXPANDABLE_STATUSES = new Set([
  "ready",
  "running",
  "failed",
  "interrupted",
  "reworking",
]);

const LOCKED_AGENT_EDIT_STATUSES = new Set([
  "running",
  "expanding",
  "verifying",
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

function collectNodeSegments(
  nodesByKey: Map<string, NodeRecord>,
  nodeKey: string
): string[] {
  const real = nodesByKey.get(nodeKey);
  if (real) {
    const segs: string[] = [];
    let cur: NodeRecord | undefined = real;
    const seen = new Set<string>();
    while (cur && !seen.has(cur.node_key)) {
      seen.add(cur.node_key);
      segs.unshift(cur.node_id);
      cur = cur.parent_node_key ? nodesByKey.get(cur.parent_node_key) : undefined;
    }
    if (segs.length > 0) return segs;
  }
  return nodeKey.split("/").filter(Boolean);
}

function findSpecNodeByKey(
  doc: StudioWorkflowDoc | null,
  nodesByKey: Map<string, NodeRecord>,
  nodeKey: string
): StudioNodeData | null {
  if (!doc || !Array.isArray(doc.nodes)) return null;
  const segments = collectNodeSegments(nodesByKey, nodeKey);
  if (segments.length === 0) return null;

  let curNodes: StudioNodeData[] = doc.nodes;
  let matched: StudioNodeData | null = null;
  let resolvedViaDynamicFallback = false;

  for (const seg of segments) {
    const direct = curNodes.find((n) => n.id === seg);
    if (direct) {
      matched = direct;
      resolvedViaDynamicFallback = false;
      curNodes = direct.workflow?.nodes ?? [];
      continue;
    }
    if (matched && matched.dynamic && inferNodeKind(matched) === "workflow") {
      // Dynamic workflow container expands into per-item child instances whose own sub-topology uses the container's workflow spec.
      resolvedViaDynamicFallback = true;
      curNodes = matched.workflow?.nodes ?? [];
      continue;
    }
    return null;
  }

  if (resolvedViaDynamicFallback) {
    const realNode = nodesByKey.get(nodeKey);
    if (realNode && realNode.kind !== "workflow" && !realNode.is_dynamic) {
      return null;
    }
  }

  return matched;
}

function buildTemplateScope(
  flowId: string,
  scopeKey: string,
  specNode: StudioNodeData
): { nodes: NodeRecord[]; edges: EdgeRecord[] } {
  if (
    inferNodeKind(specNode) !== "workflow" ||
    !specNode.workflow ||
    (specNode.workflow.nodes ?? []).length === 0
  ) {
    return { nodes: [], edges: [] };
  }

  const { nodes: rawNodes, edges: rawEdges } = ensureScopeControlNodes(
    specNode.workflow.nodes ?? [],
    specNode.workflow.edges ?? []
  );

  const nodes: NodeRecord[] = rawNodes.map((sn, idx) => {
    const kind = inferNodeKind(sn);
    const outputs =
      kind === "end"
        ? []
        : sn.outputs && sn.outputs.length > 0
        ? sn.outputs
        : defaultOutputsForKind(kind);
    return {
      flow_id: flowId,
      node_key: `${scopeKey}/${sn.id}`,
      parent_node_key: scopeKey,
      node_id: sn.id,
      title: sn.name || sn.id,
      dir_rel_path: `${String(sn.order ?? idx).padStart(2, "0")}-${sn.id}`,
      kind,
      is_dynamic: Boolean(sn.dynamic),
      mode: "template_preview",
      status: "pending",
      depends_on: (sn.depends_on ?? []).map((d) => `${scopeKey}/${d}`),
      outputs,
      active_output: null,
      agent_id:
        kind === "workflow"
          ? sn.workflow?.orchestrator?.agent ?? null
          : sn.agent ?? null,
      runtime_id: sn.runtime ?? null,
      model_id: sn.model ?? null,
      resume_session_id: null,
      last_summary: null,
      attempts: 0,
      rework_count: 0,
      human_turns: 0,
      started_at: null,
      finished_at: null,
    };
  });

  const nodeKeySet = new Set(nodes.map((n) => n.node_key));
  const edges: EdgeRecord[] = rawEdges
    .map((se) => ({
      flow_id: flowId,
      edge_id: `tpl::${scopeKey}::${se.id}`,
      scope_node_key: scopeKey,
      source_key: `${scopeKey}/${se.source}`,
      source_output: se.source_output || "next",
      target_key: `${scopeKey}/${se.target}`,
      label: se.label ?? null,
      active: false,
    }))
    .filter((e) => nodeKeySet.has(e.source_key) && nodeKeySet.has(e.target_key));

  return { nodes, edges };
}

function resolveEdgePresentation(
  edge: EdgeRecord,
  src: NodeRecord | undefined,
  tgt: NodeRecord | undefined,
  isFlowTerminal: boolean,
  isFlowPending: boolean,
  activeKeySet: Set<string>,
  runningContainerSet: Set<string>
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

  // 3. 运行中的工作流：仅在当前活跃推进前沿展示流动动效，已走完或已停止的段保持静态
  const isNodeLive = (node: NodeRecord | undefined): boolean =>
    Boolean(
      node &&
        (activeKeySet.has(node.node_key) ||
          runningContainerSet.has(node.node_key) ||
          LIVE_BUSY_NODE_STATUSES.has(node.status))
    );
  const tgtInFlight = isNodeLive(tgt);
  const srcRunning = isNodeLive(src);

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
    (src?.kind === "start" && src.status === "running" && tgtInFlight) ||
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
  workspaceId = null,
  flowId,
  flowStatus,
  workflowYaml,
  nodes,
  edges,
  selectedNodeKey,
  activeNodeKeys = [],
  agentSessions = [],
  agents = [],
  packageAgents = [],
  runtimeConfigs = [],
  defaultRuntime = null,
  pendingApprovals = [],
  scopeKey: controlledScopeKey,
  visible = true,
  onScopeChange,
  onSelectNode,
  onHighlightNode,
  onViewOrchestratorTrace,
  onInterruptNode,
  onExpandDynamicNode,
  onUpdateNodeAgent,
  onUpdateNodeOverrides,
  onSubmitApproval,
  onApplyGraphPatch,
  onForkFromNode,
  onEditAgent,
}: Props) {
  const { t } = useI18n();
  const { resolvedMode } = useTheme();
  const rfRef = useRef<ReactFlowInstance<TopoRfNode, Edge<StudioFlowEdgeData>> | null>(
    null
  );
  const [internalScopeKey, setInternalScopeKey] = useState<string | null>(null);
  const isControlledScope = controlledScopeKey !== undefined;
  const scopeKey = isControlledScope ? controlledScopeKey : internalScopeKey;
  const setScopeKey = useCallback(
    (next: string | null) => {
      setHoveredNodeId(null);
      setHoveredEdgeId(null);
      if (!isControlledScope) {
        setInternalScopeKey(next);
      }
      onScopeChange?.(next);
    },
    [isControlledScope, onScopeChange]
  );
  const [rfNodes, setRfNodes, onNodesChange] = useNodesState<TopoRfNode>([]);
  const [rfEdges, setRfEdges, onEdgesChange] = useEdgesState<Edge<StudioFlowEdgeData>>([]);
  const [layoutDirection, setLayoutDirection] = useState<LayoutDirection>("TB");
  const [zoomPercent, setZoomPercent] = useState<number>(100);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
  const [elkVersion, setElkVersion] = useState<number>(0);
  const [expandingKey, setExpandingKey] = useState<string | null>(null);
  const [configNodeKey, setConfigNodeKey] = useState<string | null>(null);
  const [savingAgent, setSavingAgent] = useState<boolean>(false);
  const [exportingImage, setExportingImage] = useState<boolean>(false);
  const [overrideRuntime, setOverrideRuntime] = useState<string>("");
  const [overrideModel, setOverrideModel] = useState<string>("");
  const [overrideBrief, setOverrideBrief] = useState<string>("");

  // M2: 原地可展开复合子图集合、展开计划审批 Modal、受控热改图 Modal
  const [expandedGroups, setExpandedGroups] = useState<Record<string, boolean>>({});
  const [ghostApprovalId, setGhostApprovalId] = useState<string | null>(null);
  const [hotInsertOpen, setHotInsertOpen] = useState<boolean>(false);
  const [hotInsertBefore, setHotInsertBefore] = useState<string>("");
  const [hotInsertId, setHotInsertId] = useState<string>("");
  const [hotInsertTitle, setHotInsertTitle] = useState<string>("");
  const [hotInsertAgent, setHotInsertAgent] = useState<string>("");
  const [hotInsertRuntime, setHotInsertRuntime] = useState<string>("");
  const [hotInsertModel, setHotInsertModel] = useState<string>("");
  const [hotInsertBrief, setHotInsertBrief] = useState<string>("");
  const [hotInsertDeps, setHotInsertDeps] = useState<string[]>([]);
  const [hotPatching, setHotPatching] = useState<boolean>(false);

  // M4: 节点级时光机分叉 Modal 状态
  const [forkTargetNode, setForkTargetNode] = useState<NodeRecord | null>(null);
  const [forkAgent, setForkAgent] = useState<string>("");
  const [forkRuntime, setForkRuntime] = useState<string>("");
  const [forkModel, setForkModel] = useState<string>("");
  const [forkBrief, setForkBrief] = useState<string>("");
  const [forking, setForking] = useState<boolean>(false);

  // 缓存每个作用域的布局坐标与异步 ELK 布局结果，避免实时对话刷新节点状态时抖动或丢失位置
  const layoutCacheRef = useRef<Map<string, Record<string, { x: number; y: number }>>>(new Map());
  const elkCacheRef = useRef<Map<string, TopoElkLayoutBundle>>(new Map());
  const layoutReqIdRef = useRef<number>(0);
  const hoveredNodeIdRef = useRef<string | null>(null);
  const hoveredEdgeIdRef = useRef<string | null>(null);
  hoveredNodeIdRef.current = hoveredNodeId;
  hoveredEdgeIdRef.current = hoveredEdgeId;
  const rfNodesRef = useRef(rfNodes);
  const rfEdgesRef = useRef(rfEdges);
  rfNodesRef.current = rfNodes;
  rfEdgesRef.current = rfEdges;
  const lastFitSigRef = useRef<string>("");
  const pendingFitRef = useRef<boolean>(false);
  const fitRafRef = useRef<number | null>(null);
  const resizeFitTimerRef = useRef<number | null>(null);
  const canvasHostRef = useRef<HTMLDivElement | null>(null);
  const lastCanvasSizeRef = useRef<{ w: number; h: number }>({ w: 0, h: 0 });
  const prevFlowIdRef = useRef<string>(flowId);
  const visibleRef = useRef<boolean>(visible);
  visibleRef.current = visible;

  // 防抖触发 fitView，避免隐藏切回或容器尺寸大幅变化时节点缩得过小
  const scheduleDebouncedFitView = useCallback((delay = 120) => {
    if (resizeFitTimerRef.current != null) {
      window.clearTimeout(resizeFitTimerRef.current);
      resizeFitTimerRef.current = null;
    }
    resizeFitTimerRef.current = window.setTimeout(() => {
      resizeFitTimerRef.current = null;
      if (!visibleRef.current) {
        pendingFitRef.current = true;
        return;
      }
      pendingFitRef.current = false;
      void rfRef.current?.fitView({ padding: 0.14, maxZoom: 1.05, duration: 0 });
    }, delay);
  }, []);

  const scheduleFitView = useCallback((duration = 0) => {
    if (!visibleRef.current) {
      pendingFitRef.current = true;
      return;
    }
    if (fitRafRef.current != null) {
      window.cancelAnimationFrame(fitRafRef.current);
      fitRafRef.current = null;
    }
    fitRafRef.current = window.requestAnimationFrame(() => {
      fitRafRef.current = null;
      if (!visibleRef.current) {
        pendingFitRef.current = true;
        return;
      }
      pendingFitRef.current = false;
      void rfRef.current?.fitView({ padding: 0.14, maxZoom: 1.05, duration });
    });
  }, []);

  useEffect(() => {
    return () => {
      if (fitRafRef.current != null) {
        window.cancelAnimationFrame(fitRafRef.current);
      }
      if (resizeFitTimerRef.current != null) {
        window.clearTimeout(resizeFitTimerRef.current);
      }
    };
  }, []);

  // 监听画布容器真实尺寸变化（初次挂载、从 display:none 恢复、窗口缩放或拖拽分屏条）
  useEffect(() => {
    const el = canvasHostRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (!rect) return;
      const w = Math.round(rect.width);
      const h = Math.round(rect.height);
      if (w < 40 || h < 40) return;
      const prev = lastCanvasSizeRef.current;
      const wasEmpty = prev.w === 0 || prev.h === 0;
      const deltaW = Math.abs(w - prev.w);
      const deltaH = Math.abs(h - prev.h);
      if (wasEmpty || deltaW > 24 || deltaH > 24) {
        lastCanvasSizeRef.current = { w, h };
        scheduleDebouncedFitView(120);
      }
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, [scheduleDebouncedFitView]);

  // 从隐藏切回可见时复用防抖 fitView
  useEffect(() => {
    if (!visible) return;
    scheduleDebouncedFitView(120);
  }, [visible, scheduleDebouncedFitView]);

  // 切换工作流时回到顶层作用域并清空旧布局缓存（仅在 flowId 实际变化时触发，避免切换右侧标签重挂载时丢失钻取层级）
  useEffect(() => {
    if (prevFlowIdRef.current === flowId) return;
    prevFlowIdRef.current = flowId;
    setScopeKey(null);
    setConfigNodeKey(null);
    setExpandedGroups({});
    setGhostApprovalId(null);
    setHoveredNodeId(null);
    setHoveredEdgeId(null);
    layoutCacheRef.current.clear();
    elkCacheRef.current.clear();
    layoutReqIdRef.current += 1;
    lastFitSigRef.current = "";
  }, [flowId, setScopeKey]);

  // 切换选中配置节点时，回填该节点的当前覆写值
  useEffect(() => {
    if (!configNodeKey) return;
    const found = nodes.find((n) => n.node_key === configNodeKey);
    let parsedDoc: StudioWorkflowDoc | null = null;
    if (workflowYaml) {
      try {
        parsedDoc = yaml.load(workflowYaml) as StudioWorkflowDoc | null;
      } catch {
        parsedDoc = null;
      }
    }
    const map = new Map(nodes.map((n) => [n.node_key, n]));
    const spec = findSpecNodeByKey(parsedDoc, map, configNodeKey);
    setOverrideRuntime(spec?.runtime ?? found?.runtime_id ?? "");
    setOverrideModel(spec?.model ?? found?.model_id ?? "");
    setOverrideBrief(spec?.prompt_brief ?? "");
  }, [configNodeKey]);

  const byKey = useMemo(() => new Map(nodes.map((n) => [n.node_key, n])), [nodes]);
  const activeKeySet = useMemo(() => new Set(activeNodeKeys), [activeNodeKeys]);
  const latestSessionStatusByNode = useMemo(() => {
    const map = new Map<string, string>();
    for (const s of agentSessions) {
      map.set(s.node_key, s.status);
    }
    return map;
  }, [agentSessions]);
  const allAgents = useMemo(
    () => [...packageAgents, ...agents],
    [packageAgents, agents]
  );

  const handleOpenAgentConfig = useCallback(
    (nodeKey: string) => {
      setConfigNodeKey((prev) => (prev === nodeKey ? null : nodeKey));
      if (byKey.has(nodeKey)) {
        onHighlightNode?.(nodeKey);
      }
    },
    [byKey, onHighlightNode]
  );

  const parsedWorkflowDoc = useMemo<StudioWorkflowDoc | null>(() => {
    if (!workflowYaml?.trim()) return null;
    try {
      const doc = yaml.load(workflowYaml) as StudioWorkflowDoc | null;
      return doc && typeof doc === "object" && Array.isArray(doc.nodes) ? doc : null;
    } catch {
      return null;
    }
  }, [workflowYaml]);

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

  const currentRealScopeNode = scopeKey ? byKey.get(scopeKey) ?? null : null;
  const currentScopeSpec = useMemo(
    () => (scopeKey ? findSpecNodeByKey(parsedWorkflowDoc, byKey, scopeKey) : null),
    [parsedWorkflowDoc, byKey, scopeKey]
  );

  // 若当前钻取的子作用域节点已不存在（且不在模板声明中），安全回退到顶层
  useEffect(() => {
    if (scopeKey && !byKey.has(scopeKey) && !currentScopeSpec) {
      setScopeKey(null);
    }
  }, [scopeKey, byKey, currentScopeSpec, setScopeKey]);

  const enterSubworkflow = useCallback(
    (nodeKey: string) => {
      const kids = childrenByParent.get(nodeKey) ?? [];
      const realNode = byKey.get(nodeKey);
      const spec = findSpecNodeByKey(parsedWorkflowDoc, byKey, nodeKey);
      const isWf = realNode
        ? realNode.kind === "workflow"
        : Boolean(spec && inferNodeKind(spec) === "workflow");
      const hasTemplate =
        isWf &&
        Boolean(spec) &&
        inferNodeKind(spec!) === "workflow" &&
        (spec!.workflow?.nodes?.length ?? 0) > 0;
      const canEnterNode =
        kids.length > 0 ||
        Boolean(realNode?.is_dynamic) ||
        (Boolean(spec?.dynamic) && !realNode) ||
        hasTemplate;
      if (!canEnterNode) return;
      setScopeKey(nodeKey);
      if (realNode) {
        onHighlightNode?.(nodeKey);
      }
    },
    [childrenByParent, byKey, parsedWorkflowDoc, setScopeKey, onHighlightNode]
  );

  // 统计每个容器节点的后代运行态（仅依据真实活跃执行中的后代，避免已停止节点仍被判定为运行中）
  const runningContainerSet = useMemo(() => {
    const running = new Set<string>();
    const hasRunning = (key: string): boolean => {
      const kids = childrenByParent.get(key) ?? [];
      for (const k of kids) {
        if (
          activeKeySet.has(k.node_key) ||
          LIVE_BUSY_NODE_STATUSES.has(k.status) ||
          hasRunning(k.node_key)
        ) {
          return true;
        }
      }
      return false;
    };
    for (const key of childrenByParent.keys()) {
      if (hasRunning(key)) running.add(key);
    }
    return running;
  }, [childrenByParent, activeKeySet]);

  const rootEndCompleted = useMemo(
    () => nodes.some((n) => !n.parent_node_key && n.kind === "end" && n.status === "completed"),
    [nodes]
  );
  const isFlowTerminal = TERMINAL_FLOW_STATUSES.has(flowStatus) || rootEndCompleted;
  const isFlowPending = flowStatus === "pending";

  const realScopeNodes = useMemo(
    () => nodes.filter((n) => (n.parent_node_key ?? null) === scopeKey),
    [nodes, scopeKey]
  );

  const { scopeNodes, scopeEdges, isTemplateScope } = useMemo(() => {
    if (scopeKey !== null && realScopeNodes.length === 0 && currentScopeSpec) {
      const tpl = buildTemplateScope(flowId, scopeKey, currentScopeSpec);
      if (tpl.nodes.length > 0) {
        return {
          scopeNodes: tpl.nodes,
          scopeEdges: tpl.edges,
          isTemplateScope: true,
        };
      }
      return {
        scopeNodes: [] as NodeRecord[],
        scopeEdges: [] as EdgeRecord[],
        isTemplateScope: false,
      };
    }

    const keySet = new Set(realScopeNodes.map((n) => n.node_key));
    const filteredEdges = edges.filter(
      (e) =>
        (e.scope_node_key ?? null) === scopeKey &&
        keySet.has(e.source_key) &&
        keySet.has(e.target_key)
    );
    return {
      scopeNodes: realScopeNodes,
      scopeEdges: filteredEdges,
      isTemplateScope: false,
    };
  }, [flowId, scopeKey, realScopeNodes, currentScopeSpec, edges]);

  const pendingPlanGates = useMemo(
    () =>
      pendingApprovals.filter(
        (a) =>
          a.flow_id === flowId &&
          a.status === "pending" &&
          a.kind === "plan_gate" &&
          a.payload.kind === "plan_gate"
      ),
    [pendingApprovals, flowId]
  );

  const planGateByNodeKey = useMemo(() => {
    const map = new Map<string, ApprovalRecord>();
    for (const apr of pendingPlanGates) {
      map.set(apr.node_key, apr);
    }
    return map;
  }, [pendingPlanGates]);

  const activeGhostApproval = useMemo(
    () => pendingPlanGates.find((a) => a.approval_id === ghostApprovalId) ?? null,
    [pendingPlanGates, ghostApprovalId]
  );

  const handleOpenGhostPlanGate = useCallback(
    (nodeKey: string) => {
      const apr = planGateByNodeKey.get(nodeKey);
      if (apr) {
        setGhostApprovalId(apr.approval_id);
      }
    },
    [planGateByNodeKey]
  );

  const toggleInlineExpand = useCallback((nodeKey: string) => {
    setExpandedGroups((prev) => ({ ...prev, [nodeKey]: !prev[nodeKey] }));
  }, []);

  // 提取某容器可原地展开的子节点与子边（剔除内部 start/end 保持复合子图紧凑清晰）
  const getInlineSubgraph = useCallback(
    (
      containerNode: NodeRecord
    ): { children: NodeRecord[]; childEdges: EdgeRecord[]; isTemplate: boolean } => {
      const realKids = (childrenByParent.get(containerNode.node_key) ?? []).filter(
        (k) => k.kind !== "start" && k.kind !== "end"
      );
      if (realKids.length > 0) {
        const kidSet = new Set(realKids.map((k) => k.node_key));
        const kidEdges = edges.filter(
          (e) =>
            e.scope_node_key === containerNode.node_key &&
            kidSet.has(e.source_key) &&
            kidSet.has(e.target_key)
        );
        return { children: realKids, childEdges: kidEdges, isTemplate: false };
      }
      if (containerNode.kind === "workflow") {
        const spec = findSpecNodeByKey(parsedWorkflowDoc, byKey, containerNode.node_key);
        if (spec && inferNodeKind(spec) === "workflow" && (spec.workflow?.nodes?.length ?? 0) > 0) {
          const tpl = buildTemplateScope(flowId, containerNode.node_key, spec);
          const workNodes = tpl.nodes.filter((k) => k.kind !== "start" && k.kind !== "end");
          const kidSet = new Set(workNodes.map((k) => k.node_key));
          const workEdges = tpl.edges.filter(
            (e) => kidSet.has(e.source_key) && kidSet.has(e.target_key)
          );
          if (workNodes.length > 0) {
            return { children: workNodes, childEdges: workEdges, isTemplate: true };
          }
        }
      }
      return { children: [], childEdges: [], isTemplate: false };
    },
    [childrenByParent, edges, parsedWorkflowDoc, byKey, flowId]
  );

  const expandableContainerKeys = useMemo(() => {
    const keys: string[] = [];
    for (const n of scopeNodes) {
      if (n.kind === "workflow" || n.is_dynamic) {
        const sub = getInlineSubgraph(n);
        if (sub.children.length > 0) keys.push(n.node_key);
      }
    }
    return keys;
  }, [scopeNodes, getInlineSubgraph]);

  const anyGroupExpanded = expandableContainerKeys.some((k) => Boolean(expandedGroups[k]));

  const expandedSig = useMemo(
    () =>
      Object.entries(expandedGroups)
        .filter(([, v]) => v)
        .map(([k]) => {
          const sub = byKey.get(k) ? getInlineSubgraph(byKey.get(k)!) : null;
          return `${k}(${sub?.children.map((c) => c.node_key).sort().join(",") ?? ""})`;
        })
        .sort()
        .join(";"),
    [expandedGroups, byKey, getInlineSubgraph]
  );

  const planGateSig = useMemo(
    () => Array.from(planGateByNodeKey.keys()).sort().join(","),
    [planGateByNodeKey]
  );

  const structureSig = useMemo(() => {
    const nSig = scopeNodes
      .map((n) => `${n.node_key}:${n.kind}:${n.outputs.map((o) => o.id).join(",")}`)
      .sort()
      .join("|");
    const eSig = scopeEdges
      .map((e) => `${e.source_key}:${e.source_output}->${e.target_key}`)
      .sort()
      .join("|");
    return `${flowId}::${scopeKey ?? "root"}::${isTemplateScope ? "tpl" : "live"}::dir=${layoutDirection}::${nSig}::${eSig}::exp[${expandedSig}]::pg[${planGateSig}]`;
  }, [flowId, scopeKey, isTemplateScope, layoutDirection, scopeNodes, scopeEdges, expandedSig, planGateSig]);

  // 两阶段异步 ELK 复合子图布局（先排已展开容器内部得精确包围盒，再排外层作用域；含请求号防竞态与卸载取消）
  useEffect(() => {
    const reqId = (layoutReqIdRef.current += 1);
    const cleanup = () => {
      layoutReqIdRef.current += 1;
    };
    if (scopeNodes.length === 0) return cleanup;
    if (elkCacheRef.current.has(structureSig)) return cleanup;

    const run = async () => {
      const inlineChildPositions: Record<string, Record<string, Point>> = {};
      const inlineSizes: Record<string, NodeDimensions> = {};
      const measuredSizes: Record<string, NodeDimensions> = {};

      const expandedTargets = scopeNodes.filter(
        (n) =>
          Boolean(expandedGroups[n.node_key]) &&
          (n.kind === "workflow" || Boolean(n.is_dynamic))
      );

      await Promise.all(
        expandedTargets.map(async (groupNode) => {
          const sub = getInlineSubgraph(groupNode);
          if (sub.children.length === 0) return;
          const innerNodes: LayoutNodeInput[] = sub.children.map((c, cIdx) => ({
            id: c.node_key,
            order: inferOrder(c, cIdx),
            kind: normalizeKind(c.kind),
            outputs: resolveOutputs(c),
            dynamic: c.is_dynamic,
          }));
          const innerEdges: LayoutEdgeInput[] = sub.childEdges.map((e) => ({
            id: e.edge_id,
            source: e.source_key,
            source_output: e.source_output || "next",
            target: e.target_key,
          }));
          const innerRes = await computeElkLayout(innerNodes, innerEdges, {
            direction: layoutDirection,
            cardWidth: TOPO_NODE_BASE_WIDTH,
            cardHeight: TOPO_NODE_HEIGHT,
            controlSize: TOPO_CONTROL_ACTUAL_SIZE,
            nodeSpacing: 32,
            layerSpacing: 46,
          });
          const normalized = normalizeInlineGroupLayout(
            groupNode,
            sub.children,
            innerRes.positions,
            layoutDirection
          );
          inlineChildPositions[groupNode.node_key] = normalized.childPositions;
          inlineSizes[groupNode.node_key] = normalized.size;
          measuredSizes[groupNode.node_key] = normalized.size;
        })
      );

      if (layoutReqIdRef.current !== reqId) return;

      // 为未展开容器与含待确认展开计划的节点补充方向感知包围尺寸
      for (const n of scopeNodes) {
        if (measuredSizes[n.node_key]) continue;
        if (n.kind === "start" || n.kind === "end") continue;
        const est = estimateStudioNodeSize(
          {
            id: n.node_key,
            order: 0,
            kind: normalizeKind(n.kind),
            outputs: resolveOutputs(n),
            dynamic: n.is_dynamic,
          },
          {
            cardWidth: TOPO_NODE_BASE_WIDTH,
            cardHeight: TOPO_NODE_HEIGHT,
            controlSize: TOPO_CONTROL_ACTUAL_SIZE,
            direction: layoutDirection,
          }
        );
        if (planGateByNodeKey.has(n.node_key)) {
          measuredSizes[n.node_key] = {
            width: est.width,
            height: Math.max(est.height, 204),
          };
        } else if (n.kind === "workflow" && n.is_dynamic) {
          measuredSizes[n.node_key] = {
            width: est.width,
            height: Math.max(est.height, 176),
          };
        } else if (n.kind === "workflow" || n.is_dynamic) {
          measuredSizes[n.node_key] = {
            width: est.width,
            height: Math.max(est.height, 156),
          };
        } else {
          measuredSizes[n.node_key] = est;
        }
      }

      const outerNodes: LayoutNodeInput[] = scopeNodes.map((n, idx) => ({
        id: n.node_key,
        order: inferOrder(n, idx),
        kind: normalizeKind(n.kind),
        outputs: resolveOutputs(n),
        dynamic: n.is_dynamic,
      }));
      const outerEdges: LayoutEdgeInput[] = scopeEdges.map((e) => ({
        id: e.edge_id,
        source: e.source_key,
        source_output: e.source_output || "next",
        target: e.target_key,
      }));

      const outerRes = await computeElkLayout(outerNodes, outerEdges, {
        direction: layoutDirection,
        cardWidth: TOPO_NODE_BASE_WIDTH,
        cardHeight: TOPO_NODE_HEIGHT,
        controlSize: TOPO_CONTROL_ACTUAL_SIZE,
        measuredSizes,
        nodeSpacing: 52,
        layerSpacing: 72,
      });

      if (layoutReqIdRef.current !== reqId) return;

      elkCacheRef.current.set(structureSig, {
        positions: outerRes.positions,
        edgeRoutes: outerRes.edgeRoutes,
        inlineChildPositions,
        inlineSizes,
      });
      setElkVersion((v) => v + 1);
    };

    void run().catch(() => {
      // ELK 计算失败时保留同步占位布局
    });

    return cleanup;
  }, [
    structureSig,
    scopeNodes,
    scopeEdges,
    expandedGroups,
    getInlineSubgraph,
    layoutDirection,
    planGateByNodeKey,
  ]);

  // 同步当前作用域的 React Flow 节点与边（瞬时同步占位 + 两阶段 ELK 正交复合子图升级 + 回边分轨与标签避让）
  useEffect(() => {
    const elkBundle = elkCacheRef.current.get(structureSig);
    const inlineLayouts = new Map<
      string,
      {
        children: NodeRecord[];
        childEdges: EdgeRecord[];
        isTemplate: boolean;
        childPositions: Record<string, Point>;
        size: NodeDimensions;
      }
    >();
    const measuredSizes: Record<string, NodeDimensions> = {};

    for (const n of scopeNodes) {
      if (!expandedGroups[n.node_key]) continue;
      if (n.kind !== "workflow" && !n.is_dynamic) continue;
      const sub = getInlineSubgraph(n);
      if (sub.children.length === 0) continue;

      const elkChildPos = elkBundle?.inlineChildPositions[n.node_key];
      const elkSize = elkBundle?.inlineSizes[n.node_key];

      if (elkChildPos && elkSize) {
        measuredSizes[n.node_key] = elkSize;
        inlineLayouts.set(n.node_key, {
          ...sub,
          childPositions: elkChildPos,
          size: elkSize,
        });
        continue;
      }

      const innerLayoutNodes: LayoutNodeInput[] = sub.children.map((c, cIdx) => ({
        id: c.node_key,
        order: inferOrder(c, cIdx),
        kind: normalizeKind(c.kind),
        outputs: resolveOutputs(c),
        dynamic: c.is_dynamic,
      }));
      const innerLayoutEdges: LayoutEdgeInput[] = sub.childEdges.map((e) => ({
        id: e.edge_id,
        source: e.source_key,
        source_output: e.source_output || "next",
        target: e.target_key,
      }));
      const innerDirSizes: Record<string, NodeDimensions> = {};
      for (const li of innerLayoutNodes) {
        innerDirSizes[li.id] = estimateStudioNodeSize(li, {
          cardWidth: TOPO_NODE_BASE_WIDTH,
          cardHeight: TOPO_NODE_HEIGHT,
          controlSize: TOPO_CONTROL_ACTUAL_SIZE,
          direction: layoutDirection,
        });
      }
      const rawChildPos = computeStudioLayout(innerLayoutNodes, innerLayoutEdges, {
        centerX: 0,
        topY: 0,
        hGap: 32,
        vGap: 42,
        cardWidth: TOPO_NODE_BASE_WIDTH,
        cardHeight: TOPO_NODE_HEIGHT,
        controlSize: TOPO_CONTROL_ACTUAL_SIZE,
        measuredSizes: innerDirSizes,
      });
      const normalized = normalizeInlineGroupLayout(
        n,
        sub.children,
        rawChildPos,
        layoutDirection
      );
      measuredSizes[n.node_key] = normalized.size;
      inlineLayouts.set(n.node_key, {
        ...sub,
        childPositions: normalized.childPositions,
        size: normalized.size,
      });
    }

    // 为未展开的复合容器与含待确认展开计划的节点补充精确尺寸估算，防止重叠
    for (const n of scopeNodes) {
      if (measuredSizes[n.node_key]) continue;
      if (n.kind === "start" || n.kind === "end") continue;
      const width = computeNodeCardWidth(
        resolveOutputs(n).length,
        TOPO_NODE_BASE_WIDTH,
        layoutDirection
      );
      const est = estimateStudioNodeSize(
        {
          id: n.node_key,
          order: 0,
          kind: normalizeKind(n.kind),
          outputs: resolveOutputs(n),
          dynamic: n.is_dynamic,
        },
        {
          cardWidth: TOPO_NODE_BASE_WIDTH,
          cardHeight: TOPO_NODE_HEIGHT,
          controlSize: TOPO_CONTROL_ACTUAL_SIZE,
          direction: layoutDirection,
        }
      );
      if (planGateByNodeKey.has(n.node_key)) {
        measuredSizes[n.node_key] = { width, height: Math.max(est.height, 204) };
      } else if (n.kind === "workflow" && n.is_dynamic) {
        measuredSizes[n.node_key] = { width, height: Math.max(est.height, 176) };
      } else if (n.kind === "workflow" || n.is_dynamic) {
        measuredSizes[n.node_key] = { width, height: Math.max(est.height, 156) };
      } else {
        measuredSizes[n.node_key] = est;
      }
    }

    // 2. 优先使用 ELK 外层坐标，未就绪时回退同步占位坐标
    let positions = elkBundle?.positions ?? layoutCacheRef.current.get(structureSig);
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
        centerX: 260,
        topY: 28,
        hGap: 48,
        vGap: 64,
        cardWidth: TOPO_NODE_BASE_WIDTH,
        cardHeight: TOPO_NODE_HEIGHT,
        controlSize: TOPO_CONTROL_ACTUAL_SIZE,
        measuredSizes,
      });
      layoutCacheRef.current.set(structureSig, positions);
    }

    const buildFlowNodeData = (
      n: NodeRecord,
      idx: number,
      templatePreview: boolean
    ): FlowTopologyNodeData => {
      const kids = templatePreview ? [] : childrenByParent.get(n.node_key) ?? [];
      const spec = findSpecNodeByKey(parsedWorkflowDoc, byKey, n.node_key);
      const tplCount =
        n.kind === "workflow" &&
        kids.length === 0 &&
        spec &&
        inferNodeKind(spec) === "workflow" &&
        (spec.workflow?.nodes?.length ?? 0) > 0
          ? ensureScopeControlNodes(spec.workflow!.nodes, spec.workflow!.edges ?? []).nodes.length
          : 0;
      const isContainer = n.kind === "workflow" || Boolean(n.is_dynamic);
      const canEnter = kids.length > 0 || tplCount > 0 || Boolean(n.is_dynamic);
      const canInline =
        !templatePreview && isContainer && getInlineSubgraph(n).children.length > 0;
      const doneChildCount = kids.filter((c) => c.status === "completed").length;
      const isControlNode = n.kind === "start" || n.kind === "end";
      const resolvedAgent = isControlNode
        ? null
        : resolveAgentProfile(
            allAgents,
            n.agent_id ||
              (n.kind === "workflow" ? DEFAULT_ORCHESTRATOR_AGENT : DEFAULT_WORKER_AGENT)
          );
      const agentDisplayName = isControlNode
        ? undefined
        : resolvedAgent
        ? resolvedAgent.name
        : n.agent_id
        ? normalizeAgentId(n.agent_id) || n.agent_id
        : n.kind === "workflow"
        ? "统一编排 Agent"
        : "默认执行 Agent";
      const runtimeDisplay = isControlNode
        ? undefined
        : resolvedAgent?.runtime_id ?? n.runtime_id ?? defaultRuntime ?? "default";

      return {
        node: n,
        order: inferOrder(n, idx),
        selected: selectedNodeKey === n.node_key || configNodeKey === n.node_key,
        isContainer,
        canEnter,
        canInlineExpand: canInline,
        hasPendingPlanGate: planGateByNodeKey.has(n.node_key),
        isTemplatePreview: templatePreview,
        templateChildCount: tplCount,
        childCount: kids.length,
        doneChildCount,
        hasRunningDescendant: templatePreview ? false : runningContainerSet.has(n.node_key),
        isLiveActive: templatePreview ? false : activeKeySet.has(n.node_key),
        latestSessionStatus: templatePreview
          ? null
          : latestSessionStatusByNode.get(n.node_key) ?? null,
        flowStatus,
        agentDisplayName,
        runtimeDisplay,
        isAgentConfigOpen: configNodeKey === n.node_key,
        layoutDirection,
        onToggleInlineExpand: canInline ? toggleInlineExpand : undefined,
        onOpenGhostPlanGate: planGateByNodeKey.has(n.node_key)
          ? handleOpenGhostPlanGate
          : undefined,
        onEnterSubworkflow: canEnter ? enterSubworkflow : undefined,
        onViewOrchestratorTrace:
          !templatePreview && n.kind === "workflow"
            ? onViewOrchestratorTrace ?? onSelectNode
            : undefined,
        onInterruptNode: templatePreview ? undefined : onInterruptNode,
        onConfigureAgent:
          !isControlNode && onUpdateNodeAgent ? handleOpenAgentConfig : undefined,
      };
    };

    const posMap = positions;
    const builtNodes: TopoRfNode[] = [];
    const allEdgesToRender: EdgeRecord[] = [...scopeEdges];
    const outerEdgeIdSet = new Set(scopeEdges.map((e) => e.edge_id));

    // 预计算外层与每个展开复合子图的绝对坐标障碍矩形（供避障路由器、回边分轨与标签防碰撞使用）
    const outerObstacles: NodeRect[] = scopeNodes.map((n, idx) => {
      const p = posMap[n.node_key] ?? { x: 160, y: 28 + idx * 140 };
      const size =
        measuredSizes[n.node_key] ??
        estimateStudioNodeSize(
          {
            id: n.node_key,
            order: inferOrder(n, idx),
            kind: normalizeKind(n.kind),
            outputs: resolveOutputs(n),
            dynamic: n.is_dynamic,
          },
          {
            cardWidth: TOPO_NODE_BASE_WIDTH,
            cardHeight: TOPO_NODE_HEIGHT,
            controlSize: TOPO_CONTROL_ACTUAL_SIZE,
            direction: layoutDirection,
          }
        );
      return { id: n.node_key, x: p.x, y: p.y, width: size.width, height: size.height };
    });
    const outerRectMap = new Map(outerObstacles.map((o) => [o.id, o]));
    const childObstaclesByGroup = new Map<string, NodeRect[]>();
    const edgeObstaclesById = new Map<string, NodeRect[]>();
    const edgeRectMapById = new Map<string, Map<string, NodeRect>>();

    scopeNodes.forEach((n, idx) => {
      const pos = posMap[n.node_key] ?? { x: 160, y: 28 + idx * 140 };
      const inline = inlineLayouts.get(n.node_key);

      if (inline) {
        const doneChildCount = inline.children.filter((c) => c.status === "completed").length;
        const groupData: CompoundGroupNodeData = {
          node: n,
          order: inferOrder(n, idx),
          selected: selectedNodeKey === n.node_key || configNodeKey === n.node_key,
          isTemplatePreview: inline.isTemplate,
          childCount: inline.children.length,
          doneChildCount,
          hasRunningDescendant: inline.isTemplate ? false : runningContainerSet.has(n.node_key),
          isLiveActive: inline.isTemplate ? false : activeKeySet.has(n.node_key),
          latestSessionStatus: inline.isTemplate
            ? null
            : latestSessionStatusByNode.get(n.node_key) ?? null,
          hasPendingPlanGate: planGateByNodeKey.has(n.node_key),
          layoutDirection,
          onToggleInlineExpand: toggleInlineExpand,
          onEnterSubworkflow: enterSubworkflow,
          onViewOrchestratorTrace:
            !inline.isTemplate && n.kind === "workflow"
              ? onViewOrchestratorTrace ?? onSelectNode
              : undefined,
          onInterruptNode: inline.isTemplate ? undefined : onInterruptNode,
          onOpenGhostPlanGate: planGateByNodeKey.has(n.node_key)
            ? handleOpenGhostPlanGate
            : undefined,
        };
        // 父复合容器必须排在所有子节点之前
        builtNodes.push({
          id: n.node_key,
          type: "compoundGroup",
          position: pos,
          selected: selectedNodeKey === n.node_key,
          style: {
            width: inline.size.width,
            height: inline.size.height,
          },
          zIndex: 0,
          data: groupData,
        });

        const groupChildObstacles: NodeRect[] = [];
        inline.children.forEach((child, cIdx) => {
          const cPos = inline.childPositions[child.node_key] ?? {
            x: COMPOUND_PAD_X,
            y: COMPOUND_HEADER_HEIGHT + COMPOUND_PAD_TOP + cIdx * 130,
          };
          const cSize = estimateStudioNodeSize(
            {
              id: child.node_key,
              order: inferOrder(child, cIdx),
              kind: normalizeKind(child.kind),
              outputs: resolveOutputs(child),
              dynamic: child.is_dynamic,
            },
            {
              cardWidth: TOPO_NODE_BASE_WIDTH,
              cardHeight: TOPO_NODE_HEIGHT,
              controlSize: TOPO_CONTROL_ACTUAL_SIZE,
              direction: layoutDirection,
            }
          );
          // React Flow 子边以画布绝对坐标绘制，这里将子节点障碍矩形偏移到绝对坐标系
          groupChildObstacles.push({
            id: child.node_key,
            x: pos.x + cPos.x,
            y: pos.y + cPos.y,
            width: cSize.width,
            height: cSize.height,
          });
          builtNodes.push({
            id: child.node_key,
            type: "flowNode",
            parentId: n.node_key,
            extent: "parent",
            position: cPos,
            selected: selectedNodeKey === child.node_key,
            zIndex: 2,
            data: buildFlowNodeData(child, cIdx, inline.isTemplate),
          });
        });

        childObstaclesByGroup.set(n.node_key, groupChildObstacles);
        const groupRectMap = new Map(groupChildObstacles.map((o) => [o.id, o]));
        for (const ce of inline.childEdges) {
          edgeObstaclesById.set(ce.edge_id, groupChildObstacles);
          edgeRectMapById.set(ce.edge_id, groupRectMap);
        }

        allEdgesToRender.push(...inline.childEdges);
      } else {
        builtNodes.push({
          id: n.node_key,
          type: "flowNode",
          position: pos,
          selected: selectedNodeKey === n.node_key,
          zIndex: 2,
          data: buildFlowNodeData(n, idx, isTemplateScope),
        });
      }
    });

    // 为外层边与各个复合子图内部分别执行回边分轨与自环编号
    const backEdgeLanes: Record<string, number> = {};
    const computeLanesForGroup = (
      groupEdges: EdgeRecord[],
      rectMap: Map<string, NodeRect>
    ) => {
      const routable = groupEdges
        .map((e) => {
          const src = byKey.get(e.source_key);
          if (!src) return null;
          const ep = computeTopoEdgeEndpoints(e, src, rectMap, layoutDirection);
          if (!ep) return null;
          return {
            id: e.edge_id,
            source: e.source_key,
            target: e.target_key,
            sx: ep.sourcePos.x,
            sy: ep.sourcePos.y,
            tx: ep.targetPos.x,
            ty: ep.targetPos.y,
          };
        })
        .filter((item): item is NonNullable<typeof item> => Boolean(item));
      Object.assign(backEdgeLanes, assignBackEdgeLanes(routable, layoutDirection));
    };

    computeLanesForGroup(scopeEdges, outerRectMap);
    for (const [groupKey, inline] of inlineLayouts.entries()) {
      const gObs = childObstaclesByGroup.get(groupKey) ?? [];
      computeLanesForGroup(
        inline.childEdges,
        new Map(gObs.map((o) => [o.id, o]))
      );
    }

    const selfLoopCounter = new Map<string, number>();
    const selfLoopIndices: Record<string, number> = {};
    const labelBoxes: Array<{ id: string; x: number; y: number; text: string }> = [];
    const labelByEdgeId: Record<string, string | undefined> = {};
    const routePointsByEdgeId: Record<string, Point[] | undefined> = {};

    for (const e of allEdgesToRender) {
      if (e.source_key === e.target_key) {
        const idx = selfLoopCounter.get(e.source_key) ?? 0;
        selfLoopIndices[e.edge_id] = idx;
        selfLoopCounter.set(e.source_key, idx + 1);
      }

      const src = byKey.get(e.source_key);
      const outPort = src?.outputs?.find((p) => p.id === (e.source_output || "next"));
      const edgeLabel =
        e.label?.trim() ||
        (e.source_output && e.source_output !== "next"
          ? outPort?.label || e.source_output
          : undefined);
      labelByEdgeId[e.edge_id] = edgeLabel;

      const isOuter = outerEdgeIdSet.has(e.edge_id);
      // 复合子图内部边不复用 ELK 相对路由点，交由 StudioFlowEdge 基于实时 Handle 绝对坐标避障绘制，确保端口像素级对齐
      const outerRoute = isOuter ? elkBundle?.edgeRoutes[e.edge_id] : undefined;
      if (outerRoute?.points?.length && outerRoute.points.length >= 2) {
        routePointsByEdgeId[e.edge_id] = outerRoute.points;
      }

      if (edgeLabel) {
        let baseLabelPos: Point | undefined = outerRoute?.labelPos;
        if (!baseLabelPos && outerRoute?.points?.length) {
          baseLabelPos = midpointOfPolyline(outerRoute.points);
        }
        if (!baseLabelPos && src) {
          const obs = isOuter ? outerObstacles : edgeObstaclesById.get(e.edge_id) ?? outerObstacles;
          const rMap = isOuter ? outerRectMap : edgeRectMapById.get(e.edge_id) ?? outerRectMap;
          const ep = computeTopoEdgeEndpoints(e, src, rMap, layoutDirection);
          if (ep) {
            const fb = buildFallbackEdgeRoute({
              edgeId: e.edge_id,
              source: e.source_key,
              target: e.target_key,
              sourcePos: ep.sourcePos,
              targetPos: ep.targetPos,
              direction: layoutDirection,
              obstacles: obs,
              laneIndex: backEdgeLanes[e.edge_id] ?? 0,
              selfLoopIndex: selfLoopIndices[e.edge_id] ?? 0,
            });
            baseLabelPos = fb.labelPos ?? midpointOfPolyline(fb.points);
          }
        }
        if (baseLabelPos) {
          labelBoxes.push({
            id: e.edge_id,
            x: baseLabelPos.x,
            y: baseLabelPos.y,
            text: edgeLabel,
          });
        }
      }
    }

    const resolvedLabelPos = resolveEdgeLabelPositions(labelBoxes, outerObstacles);

    // 计算当前悬停 1 跳焦点高亮状态
    const focusSets = computeFocusSets(
      builtNodes.map((n) => n.id),
      allEdgesToRender.map((e) => ({
        id: e.edge_id,
        source: e.source_key,
        target: e.target_key,
      })),
      { nodeId: hoveredNodeIdRef.current, edgeId: hoveredEdgeIdRef.current }
    );

    // 原位保留已有节点 measured 尺寸，防止 React Flow v12 节点卡在 visibility: hidden
    setRfNodes((prev) => {
      const prevById = new Map(prev.map((p) => [p.id, p]));
      return builtNodes.map((n) => {
        const old = prevById.get(n.id);
        const dimmed = focusSets.hasFocus && !focusSets.activeNodes.has(n.id);
        return {
          ...n,
          className: dimmed ? "is-dimmed" : undefined,
          ...(old?.measured ? { measured: old.measured } : {}),
        };
      });
    });

    const nextEdges: Edge<StudioFlowEdgeData>[] = allEdgesToRender.map((e) => {
      const src = byKey.get(e.source_key);
      const tgt = byKey.get(e.target_key);
      const { cls, markerColor, tone } = resolveEdgePresentation(
        e,
        src,
        tgt,
        isFlowTerminal,
        isFlowPending,
        activeKeySet,
        runningContainerSet
      );
      const isOuter = outerEdgeIdSet.has(e.edge_id);
      const obs = isOuter ? outerObstacles : edgeObstaclesById.get(e.edge_id) ?? outerObstacles;
      const isFocused = focusSets.hasFocus && focusSets.activeEdges.has(e.edge_id);
      const isDimmed = focusSets.hasFocus && !focusSets.activeEdges.has(e.edge_id);
      const outerRoute = isOuter ? elkBundle?.edgeRoutes[e.edge_id] : undefined;

      return {
        id: e.edge_id,
        type: "studioEdge",
        source: e.source_key,
        sourceHandle: e.source_output || "next",
        target: e.target_key,
        targetHandle: "in",
        zIndex: 4,
        className: applyEdgeFocusClasses(cls, isFocused, isDimmed),
        data: {
          tone,
          label: labelByEdgeId[e.edge_id],
          direction: layoutDirection,
          routePoints: routePointsByEdgeId[e.edge_id],
          labelPos: resolvedLabelPos[e.edge_id] ?? outerRoute?.labelPos,
          laneIndex: backEdgeLanes[e.edge_id] ?? 0,
          selfLoopIndex: selfLoopIndices[e.edge_id] ?? 0,
          dimmed: isDimmed,
          focused: isFocused,
          obstacles: obs,
        },
        markerEnd: resolveFlowEdgeMarkerUrl(
          resolveFlowEdgeMarkerToneFromColor(markerColor)
        ),
      };
    });

    setRfEdges(nextEdges);

    const fitSig = `${structureSig}::elk=${elkBundle ? 1 : 0}`;
    if (lastFitSigRef.current !== fitSig && scopeNodes.length > 0) {
      lastFitSigRef.current = fitSig;
      scheduleFitView(elkBundle ? 160 : 0);
    }
  }, [
    structureSig,
    elkVersion,
    layoutDirection,
    scopeNodes,
    scopeEdges,
    byKey,
    childrenByParent,
    runningContainerSet,
    activeKeySet,
    latestSessionStatusByNode,
    flowStatus,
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
    parsedWorkflowDoc,
    isTemplateScope,
    allAgents,
    defaultRuntime,
    configNodeKey,
    onUpdateNodeAgent,
    handleOpenAgentConfig,
    expandedGroups,
    getInlineSubgraph,
    planGateByNodeKey,
    toggleInlineExpand,
    handleOpenGhostPlanGate,
  ]);

  // 悬停 1 跳链路高亮：原位更新 className 与 dimmed/focused，避免重建节点丢失 measured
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
              className: applyEdgeFocusClasses(e.className ?? "", false, false),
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
        const nextCls = applyEdgeFocusClasses(e.className ?? "", isFocused, isDimmed);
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

  const configNode = useMemo(() => {
    if (!configNodeKey) return null;
    return (
      scopeNodes.find((n) => n.node_key === configNodeKey) ??
      byKey.get(configNodeKey) ??
      null
    );
  }, [configNodeKey, scopeNodes, byKey]);

  useEffect(() => {
    if (configNodeKey && !configNode) {
      setConfigNodeKey(null);
    }
  }, [configNodeKey, configNode]);

  const handleAgentSelectChange = useCallback(
    async (nodeKey: string, nextValue: string) => {
      if (!onUpdateNodeAgent) return;
      const nextAgentId = nextValue.trim() ? nextValue.trim() : null;
      setSavingAgent(true);
      try {
        await onUpdateNodeAgent(nodeKey, nextAgentId);
      } catch {
        // toast already emitted by caller
      } finally {
        setSavingAgent(false);
      }
    },
    [onUpdateNodeAgent]
  );

  const handleTriggerExpand = useCallback(
    async (nodeKey: string) => {
      if (!onExpandDynamicNode) return;
      setExpandingKey(nodeKey);
      try {
        await onExpandDynamicNode(nodeKey);
      } finally {
        setExpandingKey(null);
      }
    },
    [onExpandDynamicNode]
  );

  const parentScopeKey = currentRealScopeNode
    ? currentRealScopeNode.parent_node_key ?? null
    : scopeKey && scopeKey.includes("/")
    ? scopeKey.slice(0, scopeKey.lastIndexOf("/"))
    : null;
  const parentScopeLabel = parentScopeKey
    ? byKey.get(parentScopeKey)?.title ??
      findSpecNodeByKey(parsedWorkflowDoc, byKey, parentScopeKey)?.name ??
      parentScopeKey
    : "主流程";

  const canManualExpandScope = Boolean(
    currentRealScopeNode?.is_dynamic &&
      realScopeNodes.length === 0 &&
      MANUAL_EXPANDABLE_STATUSES.has(currentRealScopeNode.status) &&
      onExpandDynamicNode
  );
  const scopeStatus = currentRealScopeNode
    ? resolveNodeDisplayStatus(
        currentRealScopeNode.status,
        currentRealScopeNode.kind,
        activeKeySet.has(currentRealScopeNode.node_key),
        runningContainerSet.has(currentRealScopeNode.node_key),
        latestSessionStatusByNode.get(currentRealScopeNode.node_key) ?? null
      )
    : "pending";
  const emptyScopeDesc =
    scopeStatus === "pending"
      ? "该动态节点尚未到达执行阶段，上游前置节点完成后将根据计划动态裂化生成子任务拓扑。"
      : scopeStatus === "ready"
      ? "该动态节点已就绪，等待编排 Agent 或手动触发动态裂化展开。"
      : scopeStatus === "expanding" || scopeStatus === "waiting_plan_approval"
      ? "正在解析动态计划并准备裂化子任务，或等待人工审批动态计划。"
      : canManualExpandScope
      ? "该动态节点尚未裂化出子任务实例，可由编排 Agent 或点击下方按钮根据已批准的任务计划重新触发动态展开。"
      : "该动态节点当前暂无已裂化的子任务实例。";

  const openHotInsertModal = useCallback(
    (insertBeforeKey?: string) => {
      const scopeCount = scopeNodes.filter((n) => n.kind !== "start" && n.kind !== "end").length;
      let idx = scopeCount + 1;
      let candidate = `hot-step-${idx}`;
      while (scopeNodes.some((n) => n.node_id === candidate)) {
        idx += 1;
        candidate = `hot-step-${idx}`;
      }
      setHotInsertId(candidate);
      setHotInsertTitle(insertBeforeKey ? `补充前置步骤 ${idx}` : `热插执行节点 ${idx}`);
      setHotInsertBefore(insertBeforeKey ?? "");
      setHotInsertDeps([]);
      setHotInsertAgent("");
      setHotInsertRuntime("");
      setHotInsertModel("");
      setHotInsertBrief("");
      setHotInsertOpen(true);
    },
    [scopeNodes]
  );

  const handleSubmitHotInsert = async () => {
    if (!onApplyGraphPatch) return;
    const cleanId = hotInsertId.trim().toLowerCase().replace(/[^a-z0-9_-]/g, "-");
    if (!cleanId || !/^[a-z][a-z0-9_-]{0,63}$/.test(cleanId)) {
      toast.err("节点 ID 须以小写字母开头，仅含小写字母/数字/-/_");
      return;
    }
    if (!hotInsertTitle.trim()) {
      toast.err("请输入节点标题");
      return;
    }
    setHotPatching(true);
    try {
      await onApplyGraphPatch({
        scope_node_key: scopeKey,
        reason: `人工热插节点 ${cleanId}`,
        ops: [
          {
            op: "insert_node",
            id: cleanId,
            title: hotInsertTitle.trim(),
            agent: hotInsertAgent || null,
            runtime: hotInsertRuntime || null,
            model: hotInsertModel || null,
            prompt_brief: hotInsertBrief.trim() || null,
            depends_on: hotInsertBefore ? [] : hotInsertDeps,
            insert_before: hotInsertBefore || null,
          },
        ],
      });
      setHotInsertOpen(false);
    } finally {
      setHotPatching(false);
    }
  };

  const handleQuickHotOp = async (
    kind: "skip_node" | "rerun_node",
    nodeKey: string,
    title: string
  ) => {
    if (!onApplyGraphPatch) return;
    const targetParent = byKey.get(nodeKey)?.parent_node_key ?? null;
    setHotPatching(true);
    try {
      await onApplyGraphPatch({
        scope_node_key: targetParent,
        reason: kind === "skip_node" ? `人工跳过节点 ${title}` : `人工触发局部重跑 ${title}`,
        ops: [
          kind === "skip_node"
            ? { op: "skip_node", node_key: nodeKey, reason: "人工热干预跳过" }
            : { op: "rerun_node", node_key: nodeKey, reason: "人工热干预局部重跑" },
        ],
      });
    } finally {
      setHotPatching(false);
    }
  };

  const canHotMutate =
    Boolean(onApplyGraphPatch) && !isTemplateScope && flowStatus !== "archived" && flowStatus !== "cancelled";

  /** 导出当前作用域画布为 PNG 图片（覆盖全部节点、连线与连线标签） */
  const handleExportCanvasImage = async () => {
    if (exportingImage) return;
    setExportingImage(true);
    try {
      const res = await exportFlowCanvasImage({
        container: canvasHostRef.current,
        fileName: `${flowId}-canvas`,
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
    <div className="zf-topo-shell">
      {/* 待确认动态展开计划提示条（单行紧凑） */}
      {pendingPlanGates.length > 0 && (
        <div className="zf-ghost-alert-bar">
          <div className="zf-ghost-alert-left">
            <GitFork size={14} strokeWidth={1.5} style={{ flexShrink: 0 }} />
            <strong>待确认展开计划</strong>
          </div>
          <div className="zf-ghost-alert-actions">
            {pendingPlanGates.map((apr) => (
              <Button
                key={apr.approval_id}
                variant="secondary"
                size="sm"
                onClick={() => setGhostApprovalId(apr.approval_id)}
              >
                审核 {apr.node_key} (
                {apr.payload.kind === "plan_gate" ? apr.payload.tasks.length : 0})
              </Button>
            ))}
          </div>
        </div>
      )}

      <div className="zf-topo-canvas-host" ref={canvasHostRef}>
        {/* 画布左上角悬浮工具条 */}
        <div className="zf-topo-left-actions">
          {expandableContainerKeys.length > 0 && (
            <Button
              variant="secondary"
              size="sm"
              title={anyGroupExpanded ? "折叠所有子图" : "展开所有子图"}
              onClick={() => {
                if (anyGroupExpanded) {
                  setExpandedGroups({});
                } else {
                  const next: Record<string, boolean> = {};
                  for (const k of expandableContainerKeys) next[k] = true;
                  setExpandedGroups(next);
                }
              }}
            >
              {anyGroupExpanded ? (
                <>
                  <FoldVertical size={13} strokeWidth={1.5} /> 折叠子图
                </>
              ) : (
                <>
                  <UnfoldVertical size={13} strokeWidth={1.5} /> 展开子图 ({expandableContainerKeys.length})
                </>
              )}
            </Button>
          )}
          {canHotMutate && (
            <Button
              variant="secondary"
              size="sm"
              title="在当前作用域插入新任务节点"
              onClick={() => openHotInsertModal()}
            >
              <Plus size={13} strokeWidth={1.5} /> 插入节点
            </Button>
          )}
        </div>

        {scopeKey !== null && (
          <div className="zf-topo-top-actions">
            {isTemplateScope && canManualExpandScope && currentRealScopeNode && (
              <Button
                variant="primary"
                size="xs"
                disabled={expandingKey === currentRealScopeNode.node_key}
                onClick={() => void handleTriggerExpand(currentRealScopeNode.node_key)}
              >
                <GitFork size={12} />
                {expandingKey === currentRealScopeNode.node_key ? "展开中..." : "立即展开"}
              </Button>
            )}
            <button
              type="button"
              className="zf-topo-back-parent-btn"
              title={`返回上一级（${parentScopeLabel}）`}
              onClick={() => setScopeKey(parentScopeKey)}
            >
              <CornerUpLeft size={13} />
              <span>返回上一级</span>
            </button>
          </div>
        )}
        {scopeKey !== null && scopeNodes.length === 0 && (
          <div className="zf-topo-empty-scope">
            <Card variant="dashed" padding="lg" radius="md" className="zf-topo-empty-scope-card">
              <div className="zf-topo-empty-scope-head">
                <Badge variant="dynamic">
                  <Layers size={10} /> 动态节点
                </Badge>
                <StatusBadge status={scopeStatus} />
              </div>
              <div className="zf-topo-empty-scope-title">
                {currentRealScopeNode?.title ?? currentScopeSpec?.name ?? scopeKey}
              </div>
              <div className="zf-topo-empty-scope-desc">{emptyScopeDesc}</div>
              {currentScopeSpec && (
                <div className="zf-topo-empty-scope-meta">
                  {currentScopeSpec.plan_source && (
                    <Badge variant="neutral" mono>
                      plan: {currentScopeSpec.plan_source}
                    </Badge>
                  )}
                  {typeof currentScopeSpec.constraints?.max_nodes === "number" && (
                    <Badge variant="neutral">
                      上限 {currentScopeSpec.constraints.max_nodes} 节点
                    </Badge>
                  )}
                  {typeof currentScopeSpec.constraints?.max_concurrency === "number" && (
                    <Badge variant="neutral">
                      并发 {currentScopeSpec.constraints.max_concurrency}
                    </Badge>
                  )}
                  {currentScopeSpec.join_policy && (
                    <Badge variant="neutral" mono>
                      join: {currentScopeSpec.join_policy}
                    </Badge>
                  )}
                  {(currentScopeSpec.agent || currentRealScopeNode?.agent_id) && (
                    <Badge variant="neutral" mono>
                      {currentScopeSpec.agent ?? currentRealScopeNode?.agent_id}
                    </Badge>
                  )}
                </div>
              )}
              {(canManualExpandScope || (currentRealScopeNode && onUpdateNodeAgent)) &&
                currentRealScopeNode && (
                  <div style={{ display: "flex", justifyContent: "flex-end", gap: 6, marginTop: 2 }}>
                    {onUpdateNodeAgent && (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => setConfigNodeKey(currentRealScopeNode.node_key)}
                      >
                        <Bot size={12} /> 指定 Agent
                      </Button>
                    )}
                    {canManualExpandScope && (
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={expandingKey === currentRealScopeNode.node_key}
                        onClick={() => void handleTriggerExpand(currentRealScopeNode.node_key)}
                      >
                        <GitFork size={12} />
                        {expandingKey === currentRealScopeNode.node_key
                          ? "正在展开..."
                          : "立即展开动态节点"}
                      </Button>
                    )}
                  </div>
                )}
            </Card>
          </div>
        )}
        <div className="zf-topo-canvas">
          <ReactFlow
            // 唯一 id 避免与本窗内其它 ReactFlow 实例的 SVG marker id 冲突
            id="zf-topology-flow"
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
            onNodeClick={(_, n) => {
              const isControl =
                n.data.node.kind === "start" || n.data.node.kind === "end";
              const isGroup = n.type === "compoundGroup";
              const canEnterNode = isGroup
                ? true
                : Boolean((n.data as FlowTopologyNodeData).canEnter);
              if (n.data.isTemplatePreview) {
                if (!isControl && onUpdateNodeAgent) {
                  setConfigNodeKey(n.id);
                }
                return;
              }
              if (configNodeKey !== null && !isControl && onUpdateNodeAgent) {
                setConfigNodeKey(n.id);
                onHighlightNode?.(n.id);
                return;
              }
              if (isControl || canEnterNode) {
                if (onHighlightNode) {
                  onHighlightNode(n.id);
                } else {
                  onSelectNode(n.id);
                }
                return;
              }
              onSelectNode(n.id);
            }}
            onPaneClick={() => {
              if (configNodeKey !== null) setConfigNodeKey(null);
              setHoveredNodeId(null);
              setHoveredEdgeId(null);
            }}
            onNodeMouseEnter={(_, n) => setHoveredNodeId(n.id)}
            onNodeMouseLeave={() => setHoveredNodeId(null)}
            onEdgeMouseEnter={(_, e) => setHoveredEdgeId(e.id)}
            onEdgeMouseLeave={() => setHoveredEdgeId(null)}
            onNodeDoubleClick={(_, n) => {
              if (n.type === "compoundGroup" || (n.data as FlowTopologyNodeData).canEnter) {
                enterSubworkflow(n.id);
              }
            }}
            onNodeContextMenu={(e, n) => {
              const isControl =
                n.data.node.kind === "start" || n.data.node.kind === "end";
              const isGroup = n.type === "compoundGroup";
              const canEnterNode = isGroup
                ? true
                : Boolean((n.data as FlowTopologyNodeData).canEnter);
              const isLiveRunning =
                !n.data.isTemplatePreview &&
                (activeKeySet.has(n.id) ||
                  runningContainerSet.has(n.id) ||
                  LIVE_BUSY_NODE_STATUSES.has(n.data.node.status));

              attachContextMenu(e, {
                sections: [
                  {
                    id: "topo:node-primary",
                    items: [
                      {
                        id: "topo:node-enter-subflow",
                        label: t("ctx.enterSubworkflow"),
                        icon: <FolderTree size={13} strokeWidth={1.5} />,
                        hidden: !canEnterNode,
                        onSelect: () => enterSubworkflow(n.id),
                      },
                      {
                        id: "topo:node-trace",
                        label: t("ctx.viewNodeTrace"),
                        icon: <Activity size={13} strokeWidth={1.5} />,
                        hidden: isControl || canEnterNode || Boolean(n.data.isTemplatePreview),
                        onSelect: () => onSelectNode(n.id),
                      },
                      {
                        id: "topo:node-focus",
                        label: t("ctx.focusNode"),
                        icon: <Crosshair size={13} strokeWidth={1.5} />,
                        onSelect: () => {
                          if (onHighlightNode) {
                            onHighlightNode(n.id);
                          } else {
                            onSelectNode(n.id);
                          }
                        },
                      },
                      {
                        id: "topo:node-copy-id",
                        label: t("ctx.copyNodeId"),
                        icon: <Copy size={13} strokeWidth={1.5} />,
                        onSelect: () => {
                          void copyTextWithFeedback(n.id, t("ctx.copiedId"), t("ctx.copyFailed"));
                        },
                      },
                    ],
                  },
                  {
                    id: "topo:node-danger",
                    items: [
                      {
                        id: "topo:node-interrupt",
                        label: t("ctx.interruptNode"),
                        icon: <Square size={12} strokeWidth={1.5} />,
                        danger: true,
                        hidden: !isLiveRunning || !onInterruptNode,
                        onSelect: () => onInterruptNode?.(n.id),
                      },
                    ],
                  },
                ],
              });
            }}
            onPaneContextMenu={(e) => {
              attachContextMenu(e, {
                sections: [
                  {
                    id: "topo:pane-actions",
                    items: [
                      {
                        id: "topo:pane-back-parent",
                        label: t("ctx.backToParent"),
                        icon: <CornerUpLeft size={13} strokeWidth={1.5} />,
                        hidden: scopeKey === null,
                        onSelect: () => setScopeKey(parentScopeKey),
                      },
                      {
                        id: "topo:pane-fit-view",
                        label: t("ctx.fitView"),
                        icon: <Maximize2 size={13} strokeWidth={1.5} />,
                        onSelect: () => {
                          rfRef.current?.fitView({ padding: 0.18, duration: 220 });
                        },
                      },
                      {
                        id: "topo:pane-export-png",
                        label: t("ctx.exportPng"),
                        icon: <ImageDown size={13} strokeWidth={1.5} />,
                        disabled: exportingImage,
                        onSelect: () => {
                          void handleExportCanvasImage();
                        },
                      },
                    ],
                  },
                ],
              });
            }}
            onInit={(inst) => {
              rfRef.current = inst;
              setZoomPercent(Math.round(inst.getZoom() * 100));
              scheduleDebouncedFitView(120);
            }}
            onMove={(_, viewport) => {
              setZoomPercent(Math.round(viewport.zoom * 100));
            }}
            onMoveEnd={(_, viewport) => {
              setZoomPercent(Math.round(viewport.zoom * 100));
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
            direction={layoutDirection}
            onChangeDirection={(nextDir) => {
              setLayoutDirection(nextDir);
              setHoveredNodeId(null);
              setHoveredEdgeId(null);
              lastFitSigRef.current = "";
            }}
            zoomPercent={zoomPercent}
            onResetZoom={() => {
              void rfRef.current?.zoomTo(1, { duration: 180 });
            }}
            onFitView={() => {
              void rfRef.current?.fitView({ padding: 0.16, duration: 220 });
            }}
          />
        </div>
      </div>

      {configNode &&
        configNode.kind !== "start" &&
        configNode.kind !== "end" &&
        (() => {
          const isConfigWorkflow = configNode.kind === "workflow";
          const isConfigTemplate = configNode.mode === "template_preview";
          const isConfigFlowArchived = flowStatus === "archived";
          const isConfigLiveActive =
            !isConfigTemplate &&
            (activeKeySet.has(configNode.node_key) ||
              runningContainerSet.has(configNode.node_key) ||
              LIVE_BUSY_NODE_STATUSES.has(configNode.status));
          const isConfigDbLocked =
            !isConfigTemplate && LOCKED_AGENT_EDIT_STATUSES.has(configNode.status);
          const isLocked = isConfigFlowArchived || isConfigLiveActive || isConfigDbLocked;
          const isSelectDisabled = savingAgent || isLocked || !onUpdateNodeAgent;
          const configDisplayStatus = isConfigTemplate
            ? configNode.status
            : resolveNodeDisplayStatus(
                configNode.status,
                configNode.kind,
                activeKeySet.has(configNode.node_key),
                runningContainerSet.has(configNode.node_key),
                latestSessionStatusByNode.get(configNode.node_key) ?? null
              );

          const preferRole = isConfigWorkflow ? "orchestrator" : "executor";
          const sortByRole = (list: AgentProfile[]) =>
            [...list].sort((a, b) => {
              const pa = a.role_kind === preferRole ? 0 : 1;
              const pb = b.role_kind === preferRole ? 0 : 1;
              if (pa !== pb) return pa - pb;
              return a.id.localeCompare(b.id);
            });
          const sortedPkgAgents = sortByRole(packageAgents);
          const sortedGlobalAgents = sortByRole(agents);

          const rawBound = configNode.agent_id?.trim() ?? "";
          let selectVal = "";
          if (!rawBound) {
            if (isConfigWorkflow) {
              selectVal =
                agents.find((a) => a.id === DEFAULT_ORCHESTRATOR_AGENT)?.id ??
                DEFAULT_ORCHESTRATOR_AGENT;
            } else {
              selectVal = "";
            }
          } else if (packageAgents.some((a) => a.id === rawBound)) {
            selectVal = rawBound;
          } else if (agents.some((a) => a.id === rawBound)) {
            selectVal = rawBound;
          } else {
            const norm = normalizeAgentId(rawBound);
            const normGlobal = agents.find((a) => a.id === norm);
            selectVal = normGlobal ? normGlobal.id : rawBound;
          }

          const hasUnlistedOption =
            Boolean(selectVal) &&
            !packageAgents.some((a) => a.id === selectVal) &&
            !agents.some((a) => a.id === selectVal);

          const summaryAgentRef =
            configNode.agent_id ||
            (isConfigWorkflow ? DEFAULT_ORCHESTRATOR_AGENT : DEFAULT_WORKER_AGENT);
          const resolvedConfigAgent = resolveAgentProfile(allAgents, summaryAgentRef);

          const configKids = isConfigTemplate
            ? []
            : childrenByParent.get(configNode.node_key) ?? [];
          const configSpec = findSpecNodeByKey(parsedWorkflowDoc, byKey, configNode.node_key);
          const configCanEnter =
            configKids.length > 0 ||
            Boolean(configNode.is_dynamic) ||
            (configNode.kind === "workflow" &&
              Boolean(configSpec?.workflow?.nodes?.length));

          return (
            <div className="zf-topo-agent-drawer" aria-label="节点 Agent 指定面板">
              <div className="zf-topo-agent-drawer-head">
                <div className="zf-topo-agent-drawer-title">
                  <Badge variant={isConfigWorkflow ? "info" : "neutral"}>
                    {isConfigWorkflow ? (
                      <>
                        <FolderTree size={10} /> 子工作流
                      </>
                    ) : (
                      "任务节点"
                    )}
                  </Badge>
                  {configNode.is_dynamic && (
                    <Badge variant="dynamic">
                      <Layers size={10} /> 动态
                    </Badge>
                  )}
                  {isConfigTemplate && <Badge variant="neutral">模板</Badge>}
                  <strong className="zf-truncate" title={configNode.title}>
                    {configNode.title}
                  </strong>
                  <StatusBadge status={configDisplayStatus} />
                </div>

                <div className="zf-topo-agent-drawer-actions">
                  {!isConfigTemplate && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title={isConfigWorkflow ? "查看编排 Agent 轨迹" : "查看节点执行轨迹"}
                      onClick={() => {
                        if (isConfigWorkflow && onViewOrchestratorTrace) {
                          onViewOrchestratorTrace(configNode.node_key);
                        } else {
                          onSelectNode(configNode.node_key);
                        }
                      }}
                    >
                      <Bot size={11} /> 轨迹
                    </Button>
                  )}
                  {configCanEnter && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title="进入内部拓扑"
                      onClick={() => enterSubworkflow(configNode.node_key)}
                    >
                      <Maximize2 size={11} /> 内部
                    </Button>
                  )}
                  <Button
                    variant="ghost"
                    size="icon"
                    title="关闭"
                    aria-label="关闭节点 Agent 配置"
                    style={{ width: 22, height: 22 }}
                    onClick={() => setConfigNodeKey(null)}
                  >
                    <X size={13} />
                  </Button>
                </div>
              </div>

              <div className="zf-topo-agent-drawer-body">
                {isLocked && (
                  <div className="zf-topo-agent-notice is-warn">
                    <Lock size={12} style={{ flexShrink: 0 }} />
                    <span style={{ flex: 1 }}>
                      {isConfigFlowArchived
                        ? "当前会话已归档，不可修改节点 Agent。"
                        : isConfigLiveActive
                        ? "该节点正在运行中，请先停止该节点后再切换 Agent。"
                        : "该节点当前无活跃 Agent 运行，但节点状态尚未重置；请先重置为已停止后再切换 Agent。"}
                    </span>
                    {!isConfigFlowArchived &&
                      !isConfigLiveActive &&
                      !isConfigTemplate &&
                      onInterruptNode && (
                        <Button
                          variant="secondary"
                          size="xs"
                          onClick={() => onInterruptNode(configNode.node_key)}
                        >
                          重置为已停止
                        </Button>
                      )}
                  </div>
                )}

                {!isLocked && isConfigTemplate && (
                  <div className="zf-topo-agent-notice is-info">
                    <span>
                      当前为动态子工作流模板预览：修改后将写入本会话模板，动态展开生成的子任务将自动使用所选 Agent。
                    </span>
                  </div>
                )}

                {!isLocked && !isConfigTemplate && Boolean(configNode.resume_session_id) && (
                  <div className="zf-topo-agent-notice">
                    <span>切换 Agent 后，下次派发该节点将自动携带历史上下文，无缝平滑切换至新 Agent。</span>
                  </div>
                )}

                <Field
                  label={isConfigWorkflow ? "子工作流编排 Agent" : "节点执行 Agent"}
                  hint={
                    <code className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)" }}>
                      {configNode.node_key}
                    </code>
                  }
                >
                  <Select
                    aria-label={isConfigWorkflow ? "选择子工作流编排 Agent" : "选择节点执行 Agent"}
                    value={selectVal}
                    disabled={isSelectDisabled}
                    onChange={(e) =>
                      void handleAgentSelectChange(configNode.node_key, e.target.value)
                    }
                  >
                    {!isConfigWorkflow && (
                      <option value="">未指定（默认使用通用执行 Agent）</option>
                    )}
                    {hasUnlistedOption && (
                      <option value={selectVal}>{selectVal}（当前绑定 · 未在本地定义）</option>
                    )}
                    {sortedPkgAgents.length > 0 && (
                      <optgroup label="工作流内置 Agent">
                        {sortedPkgAgents.map((a) => (
                          <option key={a.id} value={a.id}>
                            {a.name} ({a.id})
                            {a.role_kind === "orchestrator" ? " · 编排" : ""}
                          </option>
                        ))}
                      </optgroup>
                    )}
                    <optgroup label="全局配置 Agent">
                      {sortedGlobalAgents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.name} ({a.id})
                          {a.role_kind === "orchestrator" ? " · 编排" : ""}
                        </option>
                      ))}
                    </optgroup>
                  </Select>
                </Field>

                {onUpdateNodeOverrides && !isLocked && (
                  <div className="zf-override-box" style={{ marginTop: 4 }}>
                    <div className="zf-override-box-body">
                      <div className="zf-form-grid-2">
                        <Field label="运行时覆写">
                          <Select
                            value={overrideRuntime}
                            onChange={(e) => {
                              setOverrideRuntime(e.target.value);
                              setOverrideModel("");
                            }}
                          >
                            <option value="">跟随会话</option>
                            {runtimeConfigs
                              .filter((r) => r.enabled || r.runtime_id === overrideRuntime)
                              .map((r) => (
                                <option key={r.runtime_id} value={r.runtime_id}>
                                  {r.display_name}
                                </option>
                              ))}
                          </Select>
                        </Field>
                        <Field label="模型覆写">
                          <Select
                            value={overrideModel}
                            onChange={(e) => setOverrideModel(e.target.value)}
                          >
                            <option value="">跟随会话</option>
                            {(
                              runtimeConfigs.find(
                                (r) =>
                                  r.runtime_id ===
                                  (overrideRuntime ||
                                    resolvedConfigAgent?.runtime_id ||
                                    defaultRuntime ||
                                    "")
                              )?.scan?.models ?? []
                            ).map((m) => (
                              <option key={m.id} value={m.id}>
                                {m.display_name}
                              </option>
                            ))}
                          </Select>
                        </Field>
                      </div>
                      <Field label="节点专属指令覆写（可选）">
                        <Textarea
                          rows={2}
                          value={overrideBrief}
                          placeholder="留空则沿用原工作流模板指令..."
                          onChange={(e) => setOverrideBrief(e.target.value)}
                        />
                      </Field>
                      <div style={{ display: "flex", justifyContent: "flex-end" }}>
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={savingAgent}
                          onClick={async () => {
                            setSavingAgent(true);
                            try {
                              await onUpdateNodeOverrides(configNode.node_key, {
                                agent_id: selectVal || null,
                                runtime_id: overrideRuntime || null,
                                model_id: overrideModel || null,
                                prompt_brief: overrideBrief.trim() || null,
                              });
                            } finally {
                              setSavingAgent(false);
                            }
                          }}
                        >
                          <Save size={11} /> 应用节点覆写
                        </Button>
                      </div>
                    </div>
                  </div>
                )}

                <EffectiveConfigWaterfall
                  compact
                  input={{
                    workspace_id: workspaceId,
                    agent_ref: summaryAgentRef,
                    node_runtime: overrideRuntime || configNode.runtime_id || null,
                    node_model: overrideModel || configNode.model_id || null,
                    node_prompt_brief: overrideBrief || configSpec?.prompt_brief || null,
                  }}
                />

                {/* M2 受控运行期热干预操作栏（仅非运行态真实节点可用） */}
                {canHotMutate && !isConfigTemplate && !isLocked && (
                  <div className="zf-hot-ops-box">
                    <div className="zf-hot-ops-title">
                      <GitBranch size={11} /> 运行期热干预（事务改图）
                    </div>
                    <div className="zf-hot-ops-btns">
                      {!["completed"].includes(configNode.status) && (
                        <Button
                          variant="secondary"
                          size="xs"
                          disabled={hotPatching}
                          onClick={() => openHotInsertModal(configNode.node_key)}
                        >
                          <Plus size={11} /> 前置插节点
                        </Button>
                      )}
                      {["pending", "ready", "failed", "interrupted", "blocked"].includes(configNode.status) && (
                        <Button
                          variant="ghost"
                          size="xs"
                          disabled={hotPatching}
                          onClick={() =>
                            void handleQuickHotOp("skip_node", configNode.node_key, configNode.title)
                          }
                        >
                          <FastForward size={11} /> 跳过此节点
                        </Button>
                      )}
                      {["completed", "failed", "interrupted", "blocked", "skipped", "cancelled"].includes(
                        configNode.status
                      ) && (
                        <Button
                          variant="secondary"
                          size="xs"
                          disabled={hotPatching}
                          onClick={() =>
                            void handleQuickHotOp("rerun_node", configNode.node_key, configNode.title)
                          }
                        >
                          <RotateCcw size={11} /> 局部重跑
                        </Button>
                      )}
                    </div>
                  </div>
                )}

                {/* M4 节点级时光机分叉（历史已完成/失败/运行中真实节点均可分叉） */}
                {onForkFromNode &&
                  !isConfigTemplate &&
                  configNode.kind !== "start" &&
                  configNode.kind !== "end" && (
                    <div className="zf-timetravel-box">
                      <div className="zf-timetravel-title">
                        <History size={11} /> 时光机节点分叉（Time-Travel Fork）
                      </div>
                      <p className="zf-timetravel-desc">
                        完整保留本节点上游已完成状态与金库交付件，从本节点起换模型或改指令开启独立分支。
                      </p>
                      <Button
                        variant="secondary"
                        size="xs"
                        onClick={() => {
                          setForkTargetNode(configNode);
                          setForkAgent(configNode.agent_id ?? "");
                          setForkRuntime(configNode.runtime_id ?? "");
                          setForkModel(configNode.model_id ?? "");
                          setForkBrief(configSpec?.prompt_brief ?? "");
                        }}
                      >
                        <History size={11} /> 从「{configNode.title}」分叉新工作流
                      </Button>
                    </div>
                  )}

                {onEditAgent && (
                  <div className="zf-topo-agent-drawer-foot">
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() =>
                        onEditAgent(
                          resolvedConfigAgent && resolvedConfigAgent.source !== "package"
                            ? resolvedConfigAgent
                            : null,
                          resolvedConfigAgent && resolvedConfigAgent.source !== "package"
                            ? "edit"
                            : "create"
                        )
                      }
                    >
                      <Pencil size={11} />
                      {resolvedConfigAgent && resolvedConfigAgent.source !== "package"
                        ? "侧滑就地编辑此 Agent 预设"
                        : "就地新建自定义 Agent"}
                    </Button>
                  </div>
                )}
              </div>
            </div>
          );
        })()}

      {/* 展开计划审批 Modal（在运行画布原位调整依赖、单任务模型与并发后启动子图） */}
      <Modal
        open={Boolean(activeGhostApproval)}
        onClose={() => setGhostApprovalId(null)}
        title={
          activeGhostApproval
            ? `展开计划审批 · ${activeGhostApproval.node_key}`
            : "展开计划审批"
        }
        size="xl"
      >
        {activeGhostApproval && onSubmitApproval && (
          <GhostPlanGateEditor
            approval={activeGhostApproval}
            agents={allAgents}
            runtimeConfigs={runtimeConfigs}
            onApprovePlan={async (tasks, maxConc, summary) => {
              await onSubmitApproval(activeGhostApproval.approval_id, {
                verdict: "approve_plan",
                summary,
                tasks,
                max_concurrency: maxConc,
              });
              setGhostApprovalId(null);
            }}
            onRejectPlan={async (reason) => {
              await onSubmitApproval(activeGhostApproval.approval_id, {
                verdict: "request_changes",
                summary: reason,
                comments: [],
              });
              setGhostApprovalId(null);
            }}
          />
        )}
      </Modal>

      {/* M2 事务型热插节点 Modal */}
      <Modal
        open={hotInsertOpen}
        onClose={() => setHotInsertOpen(false)}
        title={hotInsertBefore ? `在「${hotInsertBefore}」前热插节点` : "运行期事务热插新节点"}
        footer={
          <>
            <Button variant="ghost" onClick={() => setHotInsertOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={hotPatching || !hotInsertId.trim() || !hotInsertTitle.trim()}
              onClick={() => void handleSubmitHotInsert()}
            >
              <Plus size={13} /> {hotPatching ? "应用中..." : "事务写入工作流图"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="zf-form-grid-2">
            <Field label="新节点 ID（小写 slug）">
              <Input
                value={hotInsertId}
                onChange={(e) => setHotInsertId(e.target.value)}
                placeholder="例如: security-audit"
              />
            </Field>
            <Field label="节点标题">
              <Input
                value={hotInsertTitle}
                onChange={(e) => setHotInsertTitle(e.target.value)}
                placeholder="例如: 安全边界复核"
              />
            </Field>
          </div>

          <Field
            label="插入位置（切入某未运行节点之前，或留空改为按前置依赖挂载）"
            hint="事务引擎将自动执行 Kahn 无环校验并重连上下游边"
          >
            <Select
              value={hotInsertBefore}
              onChange={(e) => setHotInsertBefore(e.target.value)}
            >
              <option value="">按前置依赖挂载（不切开现有节点）</option>
              {scopeNodes
                .filter(
                  (n) =>
                    n.kind !== "start" &&
                    n.kind !== "end" &&
                    !["running", "expanding", "verifying", "waiting_for_approval", "completed"].includes(
                      n.status
                    )
                )
                .map((n) => (
                  <option key={n.node_key} value={n.node_key}>
                    切入「{n.title} ({n.node_id})」之前
                  </option>
                ))}
            </Select>
          </Field>

          {!hotInsertBefore && (
            <Field label="前置依赖节点（留空则从 start 直接出发）">
              <div className="zf-studio-toggle-chips">
                {scopeNodes
                  .filter((n) => n.kind !== "end")
                  .map((n) => {
                    const active = hotInsertDeps.includes(n.node_key);
                    return (
                      <button
                        key={n.node_key}
                        type="button"
                        className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                        onClick={() =>
                          setHotInsertDeps((prev) =>
                            active ? prev.filter((k) => k !== n.node_key) : [...prev, n.node_key]
                          )
                        }
                      >
                        {n.title} ({n.node_id})
                      </button>
                    );
                  })}
              </div>
            </Field>
          )}

          <div className="zf-form-grid-2">
            <Field label="执行 Agent">
              <Select value={hotInsertAgent} onChange={(e) => setHotInsertAgent(e.target.value)}>
                <option value="">默认执行 Agent</option>
                {allAgents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} ({a.id})
                  </option>
                ))}
              </Select>
            </Field>
            <Field label="运行时覆写（可选）">
              <Select
                value={hotInsertRuntime}
                onChange={(e) => {
                  setHotInsertRuntime(e.target.value);
                  setHotInsertModel("");
                }}
              >
                <option value="">跟随会话</option>
                {runtimeConfigs
                  .filter((r) => r.enabled)
                  .map((r) => (
                    <option key={r.runtime_id} value={r.runtime_id}>
                      {r.display_name}
                    </option>
                  ))}
              </Select>
            </Field>
          </div>

          {hotInsertRuntime && (
            <Field label="模型覆写（可选）">
              <Select value={hotInsertModel} onChange={(e) => setHotInsertModel(e.target.value)}>
                <option value="">跟随运行时默认</option>
                {(
                  runtimeConfigs.find((r) => r.runtime_id === hotInsertRuntime)?.scan?.models ?? []
                ).map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.display_name}
                  </option>
                ))}
              </Select>
            </Field>
          )}

          <Field label="任务执行简报（Prompt Brief）">
            <Textarea
              rows={3}
              value={hotInsertBrief}
              onChange={(e) => setHotInsertBrief(e.target.value)}
              placeholder="告诉执行 Agent 这个热插节点需要完成什么具体工程交付..."
            />
          </Field>
        </div>
      </Modal>

      {/* M4 节点级时光机分叉 Modal */}
      <Modal
        open={Boolean(forkTargetNode)}
        onClose={() => setForkTargetNode(null)}
        title={
          forkTargetNode
            ? `时光机分叉 · 从「${forkTargetNode.title}」出发`
            : "时光机节点分叉"
        }
        subtitle={
          forkTargetNode
            ? `源工作流 ${flowId} · 分叉点 ${forkTargetNode.node_key}`
            : undefined
        }
        footer={
          <>
            <Button variant="ghost" onClick={() => setForkTargetNode(null)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={forking || !forkTargetNode || !onForkFromNode}
              onClick={async () => {
                if (!forkTargetNode || !onForkFromNode) return;
                setForking(true);
                try {
                  await onForkFromNode(forkTargetNode.node_key, {
                    override_agent: forkAgent.trim() || null,
                    override_runtime: forkRuntime.trim() || null,
                    override_model: forkModel.trim() || null,
                    override_prompt_brief: forkBrief.trim() || null,
                  });
                  setForkTargetNode(null);
                  setConfigNodeKey(null);
                } finally {
                  setForking(false);
                }
              }}
            >
              <History size={13} /> {forking ? "分叉构建中..." : "创建分叉工作流并切换"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="zf-config-hint-banner">
            将完整克隆该节点上游的所有已完成节点状态与金库交付件（含 BLAKE3 完整性基线），仅将分叉点置为{" "}
            <code className="zf-inline-code">ready</code>、下游重置为{" "}
            <code className="zf-inline-code">pending</code>，源工作流不受任何影响。
          </div>

          <div className="zf-form-grid-2">
            <Field label="分叉点执行 Agent（可选覆写）">
              <Select value={forkAgent} onChange={(e) => setForkAgent(e.target.value)}>
                <option value="">沿用原节点 Agent</option>
                {allAgents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} ({a.id})
                  </option>
                ))}
              </Select>
            </Field>
            <Field label="运行时覆写（可选）">
              <Select
                value={forkRuntime}
                onChange={(e) => {
                  setForkRuntime(e.target.value);
                  setForkModel("");
                }}
              >
                <option value="">沿用原节点/跟随会话</option>
                {runtimeConfigs
                  .filter((r) => r.enabled)
                  .map((r) => (
                    <option key={r.runtime_id} value={r.runtime_id}>
                      {r.display_name}
                    </option>
                  ))}
              </Select>
            </Field>
          </div>

          <Field label="模型覆写（可选，便于 A/B 切换更强模型对比效果）">
            <Select value={forkModel} onChange={(e) => setForkModel(e.target.value)}>
              <option value="">沿用原节点/跟随会话</option>
              {(
                runtimeConfigs.find(
                  (r) => r.runtime_id === (forkRuntime || defaultRuntime || "")
                )?.scan?.models ?? []
              ).map((m) => (
                <option key={m.id} value={m.id}>
                  {m.display_name}
                </option>
              ))}
            </Select>
          </Field>

          <Field label="分叉点专属指令覆写（可选）">
            <Textarea
              rows={3}
              value={forkBrief}
              onChange={(e) => setForkBrief(e.target.value)}
              placeholder="例如：改用更保守的并发锁方案，或补充边界集成测试..."
            />
          </Field>
        </div>
      </Modal>
    </div>
  );
}

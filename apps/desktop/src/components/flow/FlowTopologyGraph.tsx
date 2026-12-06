import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import yaml from "js-yaml";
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
import {
  Bot,
  CornerUpLeft,
  FolderTree,
  Layers,
  Lock,
  Maximize2,
  Settings,
  Sparkles,
  X,
} from "lucide-react";
import { useTheme } from "../../theme/ThemeProvider";
import type {
  AgentProfile,
  AgentSessionRecord,
  EdgeRecord,
  NodeKind,
  NodeRecord,
  OutputPortSpec,
  RuntimeView,
} from "../../types";
import {
  Badge,
  Button,
  Field,
  Select,
  StatusBadge,
  resolveNodeDisplayStatus,
} from "../ui";
import { AgentInheritanceSummary } from "../studio/AgentInheritanceSummary";
import {
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../studio/StudioFlowEdge";
import {
  computeStudioLayout,
  type LayoutEdgeInput,
  type LayoutNodeInput,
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
  FlowTopologyNode,
  TOPO_CONTROL_SIZE,
  TOPO_NODE_BASE_WIDTH,
  TOPO_NODE_HEIGHT,
  type FlowTopologyNodeData,
} from "./FlowTopologyNode";

const NODE_TYPES = {
  flowNode: FlowTopologyNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

interface Props {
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
  scopeKey?: string | null;
  visible?: boolean;
  onScopeChange?: (scopeKey: string | null) => void;
  onSelectNode: (nodeKey: string) => void;
  onHighlightNode?: (nodeKey: string) => void;
  onViewOrchestratorTrace?: (nodeKey: string) => void;
  onInterruptNode?: (nodeKey: string) => void;
  onExpandDynamicNode?: (nodeKey: string) => Promise<void> | void;
  onUpdateNodeAgent?: (nodeKey: string, agentId: string | null) => Promise<void> | void;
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
  scopeKey: controlledScopeKey,
  visible = true,
  onScopeChange,
  onSelectNode,
  onHighlightNode,
  onViewOrchestratorTrace,
  onInterruptNode,
  onExpandDynamicNode,
  onUpdateNodeAgent,
  onOpenSettings,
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
  const [expandingKey, setExpandingKey] = useState<string | null>(null);
  const [configNodeKey, setConfigNodeKey] = useState<string | null>(null);
  const [savingAgent, setSavingAgent] = useState<boolean>(false);

  // 缓存每个作用域的布局坐标，避免实时对话刷新节点状态时抖动或丢失位置
  const layoutCacheRef = useRef<Map<string, Record<string, { x: number; y: number }>>>(new Map());
  const lastFitSigRef = useRef<string>("");
  const pendingFitRef = useRef<boolean>(false);
  const fitRafRef = useRef<number | null>(null);
  const prevFlowIdRef = useRef<string>(flowId);
  const visibleRef = useRef<boolean>(visible);
  visibleRef.current = visible;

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
      void rfRef.current?.fitView({ padding: 0.16, duration });
    });
  }, []);

  useEffect(() => {
    return () => {
      if (fitRafRef.current != null) {
        window.cancelAnimationFrame(fitRafRef.current);
      }
    };
  }, []);

  // 从隐藏切回可见时，若期间发生过作用域/结构变更，立即无动画贴合视口
  useEffect(() => {
    if (visible && pendingFitRef.current) {
      scheduleFitView(0);
    }
  }, [visible, scheduleFitView]);

  // 切换工作流时回到顶层作用域并清空旧布局缓存（仅在 flowId 实际变化时触发，避免切换右侧标签重挂载时丢失钻取层级）
  useEffect(() => {
    if (prevFlowIdRef.current === flowId) return;
    prevFlowIdRef.current = flowId;
    setScopeKey(null);
    setConfigNodeKey(null);
    layoutCacheRef.current.clear();
    lastFitSigRef.current = "";
  }, [flowId, setScopeKey]);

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

  const structureSig = useMemo(() => {
    const nSig = scopeNodes
      .map((n) => `${n.node_key}:${n.kind}:${n.outputs.map((o) => o.id).join(",")}`)
      .sort()
      .join("|");
    const eSig = scopeEdges
      .map((e) => `${e.source_key}:${e.source_output}->${e.target_key}`)
      .sort()
      .join("|");
    return `${flowId}::${scopeKey ?? "root"}::${isTemplateScope ? "tpl" : "live"}::${nSig}::${eSig}`;
  }, [flowId, scopeKey, isTemplateScope, scopeNodes, scopeEdges]);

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
        centerX: 260,
        topY: 28,
        hGap: 48,
        vGap: 56,
        cardWidth: TOPO_NODE_BASE_WIDTH,
        cardHeight: TOPO_NODE_HEIGHT,
        controlSize: { ...TOPO_CONTROL_SIZE },
      });
      layoutCacheRef.current.set(structureSig, positions);
    }

    const posMap = positions;
    setRfNodes((prev) => {
      const prevMap = new Map(prev.map((n) => [n.id, n]));
      return scopeNodes.map((n, idx) => {
        const kids = isTemplateScope ? [] : childrenByParent.get(n.node_key) ?? [];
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
        const doneChildCount = kids.filter((c) => c.status === "completed").length;
        const pos = posMap[n.node_key] ?? { x: 160, y: 28 + idx * 140 };
        const existing = prevMap.get(n.node_key);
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
          : resolvedAgent?.runtime_id ??
            n.runtime_id ??
            defaultRuntime ??
            "default";

        const nextData: FlowTopologyNodeData = {
          node: n,
          order: inferOrder(n, idx),
          selected: selectedNodeKey === n.node_key || configNodeKey === n.node_key,
          isContainer,
          canEnter,
          isTemplatePreview: isTemplateScope,
          templateChildCount: tplCount,
          childCount: kids.length,
          doneChildCount,
          hasRunningDescendant: isTemplateScope ? false : runningContainerSet.has(n.node_key),
          isLiveActive: isTemplateScope ? false : activeKeySet.has(n.node_key),
          latestSessionStatus: isTemplateScope
            ? null
            : latestSessionStatusByNode.get(n.node_key) ?? null,
          agentDisplayName,
          runtimeDisplay,
          isAgentConfigOpen: configNodeKey === n.node_key,
          onEnterSubworkflow: canEnter ? enterSubworkflow : undefined,
          onViewOrchestratorTrace:
            !isTemplateScope && n.kind === "workflow"
              ? onViewOrchestratorTrace ?? onSelectNode
              : undefined,
          onInterruptNode: isTemplateScope ? undefined : onInterruptNode,
          onConfigureAgent:
            !isControlNode && onUpdateNodeAgent ? handleOpenAgentConfig : undefined,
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
        isFlowPending,
        activeKeySet,
        runningContainerSet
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
      lastFitSigRef.current = structureSig;
      scheduleFitView(0);
    }
  }, [
    structureSig,
    scopeNodes,
    scopeEdges,
    byKey,
    childrenByParent,
    runningContainerSet,
    activeKeySet,
    latestSessionStatusByNode,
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
  ]);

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

  return (
    <div className="zf-topo-shell">
      <div className="zf-topo-canvas-host">
        {scopeKey !== null && (
          <div className="zf-topo-top-actions">
            {isTemplateScope && canManualExpandScope && currentRealScopeNode && (
              <Button
                variant="primary"
                size="xs"
                disabled={expandingKey === currentRealScopeNode.node_key}
                onClick={() => void handleTriggerExpand(currentRealScopeNode.node_key)}
              >
                <Sparkles size={11} />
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
            <div className="zf-topo-empty-scope-card">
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
                        <Sparkles size={12} />
                        {expandingKey === currentRealScopeNode.node_key
                          ? "正在展开..."
                          : "立即展开动态节点"}
                      </Button>
                    )}
                  </div>
                )}
            </div>
          </div>
        )}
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
            onNodeClick={(_, n) => {
              const isControl =
                n.data.node.kind === "start" || n.data.node.kind === "end";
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
              if (isControl || n.data.canEnter) {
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
            }}
            onNodeDoubleClick={(_, n) => {
              if (n.data.canEnter) {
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
                    <span>切换 Agent 后，下次派发该节点将自动清理旧会话并以新 Agent 启动。</span>
                  </div>
                )}

                <Field
                  label={isConfigWorkflow ? "子工作流编排 Agent" : "节点执行 Agent"}
                  hint={
                    <code className="zf-mono" style={{ fontSize: 10.5 }}>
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

                <AgentInheritanceSummary
                  agentRef={summaryAgentRef}
                  agents={allAgents}
                  runtimeConfigs={runtimeConfigs}
                  roleHint={
                    resolvedConfigAgent?.source === "package"
                      ? "当前为该工作流插件包内置 Agent；可直接切换为任意全局配置 Agent。"
                      : "以上 Runtime、模型、Skills、MCP、CLI、Hooks 与提示词将自动跟随所选 Agent。"
                  }
                />

                {onOpenSettings && (
                  <div className="zf-topo-agent-drawer-foot">
                    <Button variant="ghost" size="xs" onClick={onOpenSettings}>
                      <Settings size={11} /> 前往「设置 → Agents」管理配置
                    </Button>
                  </div>
                )}
              </div>
            </div>
          );
        })()}
    </div>
  );
}

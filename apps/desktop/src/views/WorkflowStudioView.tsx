import { useCallback, useEffect, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  MarkerType,
  ReactFlow,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type EdgeChange,
  type Node,
  type NodeChange,
  type ReactFlowInstance,
} from "@xyflow/react";
import yaml from "js-yaml";
import {
  ArrowRight,
  Check,
  Code2,
  CornerUpLeft,
  FilePlus2,
  FolderTree,
  GitBranch,
  Layers,
  LayoutGrid,
  Lock,
  Plus,
  SlidersHorizontal,
  Trash2,
  Upload,
} from "lucide-react";
import { api } from "../api";
import {
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../components/studio/StudioFlowEdge";
import {
  StudioFlowNode,
  type StudioFlowNodeData,
} from "../components/studio/StudioFlowNode";
import {
  computeStudioLayout,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../components/studio/studioLayout";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  Textarea,
  toast,
} from "../components/ui";
import { useTheme } from "../theme/ThemeProvider";
import type {
  AgentProfile,
  MarketEntry,
  NodeKind,
  OutputKind,
  OutputPortSpec,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../types";

interface StudioArtifact {
  name: string;
  type: "markdown" | "code" | "binary";
  template?: string;
  path: string;
}

interface StudioEdgeData {
  id: string;
  source: string;
  source_output?: string;
  target: string;
  label?: string;
}

interface StudioSubWorkflowData {
  orchestrator?: {
    agent: string;
    runtime?: string;
    model?: string;
    reasoning_effort?: string;
  };
  nodes: StudioNodeData[];
  edges?: StudioEdgeData[];
}

interface StudioNodeData {
  id: string;
  order: number;
  name: string;
  kind?: NodeKind;
  dynamic?: boolean;
  depends_on?: string[];
  outputs?: OutputPortSpec[];
  workflow?: StudioSubWorkflowData;
  prompt_brief?: string;
  agent?: string;
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  mcp?: string[];
  cli?: string[];
  artifacts?: StudioArtifact[];
  review_gate?: { artifacts: string[]; required: boolean; title?: string };
  plan_source?: string;
  constraints?: {
    max_nodes?: number;
    max_concurrency?: number;
    require_acyclic?: boolean;
    approve_plan_before_expand?: boolean;
  };
}

interface StudioWorkflowDoc {
  schema: string;
  id: string;
  name: string;
  version: string;
  description?: string;
  orchestrator: {
    agent: string;
    runtime?: string;
    model?: string;
    reasoning_effort?: string;
  };
  shared?: {
    runtime?: string;
    model?: string;
    reasoning_effort?: string;
    skills?: string[];
    mcp?: string[];
    hooks?: string[];
    cli?: string[];
  };
  nodes: StudioNodeData[];
  edges?: StudioEdgeData[];
}

const NODE_TYPES = {
  studioNode: StudioFlowNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

const SLUG_REGEX = /^[a-z][a-z0-9_-]{0,63}$/;

const DEFAULT_STUDIO_YAML = `schema: zeroflow/v1
id: custom-delivery
name: 自定义交付流
version: 3.0.0
description: 需求澄清与并行研发交付流
orchestrator:
  agent: zf.core/orchestrator
shared:
  skills: [zf-core]
  mcp: [zeroflow-core]
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    agent: zf.core/worker
    outputs:
      - id: next
        kind: next
        label: 下一步
      - id: error
        kind: error
        label: 异常返工
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
  - id: dev-tasks
    order: 2
    name: 开发子工作流
    kind: workflow
    dynamic: true
    outputs:
      - id: next
        kind: next
        label: 收敛完成
    workflow:
      orchestrator:
        agent: zf.core/orchestrator
      nodes:
        - id: start
          order: 0
          name: 开始
          kind: start
        - id: implement
          order: 1
          name: 编码实现
          kind: task
          agent: zf.core/worker
        - id: end
          order: 99
          name: 结束
          kind: end
      edges:
        - id: es-1
          source: start
          source_output: next
          target: implement
        - id: es-2
          source: implement
          source_output: next
          target: end
  - id: end
    order: 99
    name: 结束
    kind: end
edges:
  - id: e-1
    source: start
    source_output: next
    target: clarify
  - id: e-2
    source: clarify
    source_output: next
    target: dev-tasks
  - id: e-3
    source: dev-tasks
    source_output: next
    target: end
`;

function buildNewWorkflowYaml(opts: {
  id: string;
  name: string;
  version: string;
  preset: "blank" | "single";
}): string {
  const doc: StudioWorkflowDoc = {
    schema: "zeroflow/v1",
    id: opts.id,
    name: opts.name,
    version: opts.version || "1.0.0",
    orchestrator: {
      agent: "zf.core/orchestrator",
    },
    shared: {
      skills: ["zf-core"],
      mcp: ["zeroflow-core"],
    },
    nodes:
      opts.preset === "single"
        ? [
            {
              id: "start",
              order: 0,
              name: "开始",
              kind: "start",
              outputs: [{ id: "next", kind: "next", label: "下一步" }],
            },
            {
              id: "task-1",
              order: 1,
              name: "任务 1",
              kind: "task",
              agent: "zf.core/worker",
              outputs: [{ id: "next", kind: "next", label: "下一步" }],
            },
            {
              id: "end",
              order: 99,
              name: "结束",
              kind: "end",
            },
          ]
        : [
            {
              id: "start",
              order: 0,
              name: "开始",
              kind: "start",
              outputs: [{ id: "next", kind: "next", label: "下一步" }],
            },
            {
              id: "end",
              order: 99,
              name: "结束",
              kind: "end",
            },
          ],
    edges:
      opts.preset === "single"
        ? [
            { id: "e-1", source: "start", source_output: "next", target: "task-1" },
            { id: "e-2", source: "task-1", source_output: "next", target: "end" },
          ]
        : [{ id: "e-1", source: "start", source_output: "next", target: "end" }],
  };
  return yaml.dump(doc, { lineWidth: 100 });
}

interface Props {
  marketEntries: MarketEntry[];
  runtimeConfigs: RuntimeView[];
  agents: AgentProfile[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onPublished: () => Promise<void>;
}

function toggleArrayItem(arr: string[] | undefined, value: string): string[] | undefined {
  const list = arr ?? [];
  const next = list.includes(value) ? list.filter((x) => x !== value) : [...list, value];
  return next.length > 0 ? next : undefined;
}

function parseCommaCli(raw: string): string[] | undefined {
  const arr = raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  return arr.length > 0 ? arr : undefined;
}

function defaultOutputsForKind(kind: NodeKind): OutputPortSpec[] {
  if (kind === "end") return [];
  return [{ id: "next", kind: "next", label: "下一步" }];
}

function inferNodeKind(node: StudioNodeData): NodeKind {
  if (node.kind) return node.kind;
  if (node.id === "start") return "start";
  if (node.id === "end") return "end";
  if (node.workflow) return "workflow";
  return "task";
}

function posKey(scopePath: string[], nodeId: string): string {
  return scopePath.length > 0 ? `${scopePath.join("/")}/${nodeId}` : nodeId;
}

function getScopeContainer(
  doc: StudioWorkflowDoc,
  scopePath: string[]
): {
  nodes: StudioNodeData[];
  edges: StudioEdgeData[];
  breadcrumbs: Array<{ id: string; name: string }>;
} | null {
  let nodes = doc.nodes ?? [];
  let edges = doc.edges ?? [];
  const breadcrumbs: Array<{ id: string; name: string }> = [];

  for (const seg of scopePath) {
    const found = nodes.find((n) => n.id === seg && inferNodeKind(n) === "workflow");
    if (!found) return null;
    breadcrumbs.push({ id: found.id, name: found.name });
    if (!found.workflow) {
      found.workflow = { nodes: [], edges: [] };
    }
    nodes = found.workflow.nodes ?? [];
    edges = found.workflow.edges ?? [];
  }
  return { nodes, edges, breadcrumbs };
}

function ensureScopeControlNodes(
  nodes: StudioNodeData[],
  edges: StudioEdgeData[]
): { nodes: StudioNodeData[]; edges: StudioEdgeData[] } {
  const nextNodes = [...nodes];
  const nextEdges = [...edges];
  if (!nextNodes.some((n) => inferNodeKind(n) === "start")) {
    nextNodes.unshift({
      id: "start",
      order: 0,
      name: "开始",
      kind: "start",
      outputs: defaultOutputsForKind("start"),
    });
  }
  if (!nextNodes.some((n) => inferNodeKind(n) === "end")) {
    nextNodes.push({
      id: "end",
      order: 99,
      name: "结束",
      kind: "end",
      outputs: [],
    });
  }
  if (nextEdges.length === 0) {
    for (const n of nextNodes) {
      for (const dep of n.depends_on ?? []) {
        nextEdges.push({
          id: `${dep}->${n.id}`,
          source: dep,
          source_output: "next",
          target: n.id,
        });
      }
    }
  }
  return { nodes: nextNodes, edges: nextEdges };
}

function applyScopeGraph(
  doc: StudioWorkflowDoc,
  scopePath: string[],
  mutator: (nodes: StudioNodeData[], edges: StudioEdgeData[]) => {
    nodes: StudioNodeData[];
    edges: StudioEdgeData[];
  }
) {
  if (scopePath.length === 0) {
    const base = ensureScopeControlNodes(doc.nodes ?? [], doc.edges ?? []);
    const res = mutator(base.nodes, base.edges);
    doc.nodes = res.nodes;
    doc.edges = res.edges;
    return;
  }

  let curNodes = doc.nodes ?? [];
  for (let i = 0; i < scopePath.length - 1; i++) {
    const seg = scopePath[i];
    const wfNode = curNodes.find((n) => n.id === seg && inferNodeKind(n) === "workflow");
    if (!wfNode) return;
    if (!wfNode.workflow) wfNode.workflow = { nodes: [], edges: [] };
    curNodes = wfNode.workflow.nodes;
  }
  const leafId = scopePath[scopePath.length - 1];
  const leafWf = curNodes.find((n) => n.id === leafId && inferNodeKind(n) === "workflow");
  if (!leafWf) return;
  if (!leafWf.workflow) leafWf.workflow = { nodes: [], edges: [] };
  const base = ensureScopeControlNodes(leafWf.workflow.nodes ?? [], leafWf.workflow.edges ?? []);
  const res = mutator(base.nodes, base.edges);
  leafWf.workflow.nodes = res.nodes;
  leafWf.workflow.edges = res.edges;
}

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

export function WorkflowStudioView({
  marketEntries,
  runtimeConfigs,
  agents,
  sharedSkills,
  sharedMcps,
  onPublished,
}: Props) {
  const { resolvedMode } = useTheme();
  const [yamlText, setYamlText] = useState(DEFAULT_STUDIO_YAML);
  const [scopePath, setScopePath] = useState<string[]>([]);
  const [nodes, setNodes, onNodesChange] = useNodesState<Node<StudioFlowNodeData>>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge<StudioFlowEdgeData>>([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [inspectorTab, setInspectorTab] = useState<"props" | "shared" | "yaml">("props");
  const [loadEntryKey, setLoadEntryKey] = useState<string>("");

  // New Canvas Modal state
  const [newCanvasOpen, setNewCanvasOpen] = useState(false);
  const [newWfName, setNewWfName] = useState("新建工作流");
  const [newWfId, setNewWfId] = useState("new-workflow");
  const [newWfVersion, setNewWfVersion] = useState("1.0.0");
  const [newWfPreset, setNewWfPreset] = useState<"blank" | "single">("blank");

  const positionsRef = useRef<Record<string, { x: number; y: number }>>({});
  const rfInstanceRef = useRef<ReactFlowInstance<
    Node<StudioFlowNodeData>,
    Edge<StudioFlowEdgeData>
  > | null>(null);
  const selectedNodeIdRef = useRef<string | null>(null);
  const selectedEdgeIdRef = useRef<string | null>(null);
  selectedNodeIdRef.current = selectedNodeId;
  selectedEdgeIdRef.current = selectedEdgeId;

  const scheduleFitView = useCallback((duration = 0) => {
    window.requestAnimationFrame(() => {
      void rfInstanceRef.current?.fitView({ padding: 0.2, duration });
    });
  }, []);

  const parseDoc = useCallback(
    (raw?: string): StudioWorkflowDoc | null => {
      try {
        return yaml.load(raw ?? yamlText) as StudioWorkflowDoc;
      } catch {
        return null;
      }
    },
    [yamlText]
  );

  const selectEdge = useCallback((edgeId: string) => {
    setSelectedEdgeId(edgeId);
    setSelectedNodeId(null);
    setInspectorTab("props");
  }, []);

  const enterSubworkflow = useCallback(
    (nodeId: string) => {
      setScopePath((prev) => [...prev, nodeId]);
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      scheduleFitView();
    },
    [scheduleFitView]
  );

  const syncGraphFromYaml = useCallback(
    (
      sourceYaml: string,
      activeScope: string[],
      explicitPositions?: Record<string, { x: number; y: number }>
    ) => {
      try {
        const doc = yaml.load(sourceYaml) as StudioWorkflowDoc;
        if (!doc || !Array.isArray(doc.nodes)) return;
        const container = getScopeContainer(doc, activeScope);
        if (!container) {
          setScopePath([]);
          return;
        }
        const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );
        const byId = new Map(scopeNodes.map((n) => [n.id, n]));

        // Compute clean hierarchical layout for any node without saved coordinates
        const needsFallback = scopeNodes.some((n) => {
          const pk = posKey(activeScope, n.id);
          return !(
            explicitPositions?.[pk] ??
            explicitPositions?.[n.id] ??
            positionsRef.current[pk]
          );
        });
        const fallbackPos = needsFallback
          ? computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges)
          : {};

        const rfNodes: Node<StudioFlowNodeData>[] = scopeNodes.map((n, idx) => {
          const pk = posKey(activeScope, n.id);
          const saved =
            explicitPositions?.[pk] ??
            explicitPositions?.[n.id] ??
            positionsRef.current[pk];
          const pos = saved ?? fallbackPos[n.id] ?? { x: 260, y: 40 + idx * 160 };
          positionsRef.current[pk] = pos;
          const kind = inferNodeKind(n);
          const outputs =
            kind === "end"
              ? []
              : n.outputs && n.outputs.length > 0
              ? n.outputs
              : defaultOutputsForKind(kind);

          return {
            id: n.id,
            type: "studioNode",
            position: pos,
            selected: n.id === selectedNodeIdRef.current,
            data: {
              nodeId: n.id,
              order: n.order ?? idx + 1,
              title: n.name,
              kind,
              dynamic: Boolean(n.dynamic),
              outputs,
              runtime: n.runtime ?? doc.shared?.runtime,
              agent: n.agent,
              subNodeCount: n.workflow?.nodes?.length ?? 0,
              onEnterSubworkflow: kind === "workflow" ? enterSubworkflow : undefined,
            },
          };
        });

        const rfEdges: Edge<StudioFlowEdgeData>[] = scopeEdges
          .filter((e) => byId.has(e.source) && byId.has(e.target))
          .map((e) => {
            const srcNode = byId.get(e.source)!;
            const outPort = (
              srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))
            ).find((p) => p.id === (e.source_output || "next"));
            const tone = outPort?.kind ?? (e.source_output === "error" ? "error" : "next");
            const toneClass = edgeToneClass(tone);
            const isSel = e.id === selectedEdgeIdRef.current;
            const markerColor = isSel
              ? "var(--zf-accent)"
              : tone === "error"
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
              selected: isSel,
              className: toneClass,
              data: {
                tone,
                label: e.label?.trim() ? e.label : undefined,
                onSelectEdge: selectEdge,
              },
              markerEnd: {
                type: MarkerType.ArrowClosed,
                color: markerColor,
                width: 16,
                height: 16,
              },
            };
          });

        setNodes(rfNodes);
        setEdges(rfEdges);
      } catch {
        // ignore syntax errors while typing YAML
      }
    },
    [enterSubworkflow, selectEdge, setNodes, setEdges]
  );

  useEffect(() => {
    syncGraphFromYaml(yamlText, scopePath);
  }, [yamlText, scopePath, syncGraphFromYaml]);

  // Keep React Flow visual selection synchronized with selectedNodeId / selectedEdgeId
  useEffect(() => {
    setNodes((prev) =>
      prev.map((n) =>
        n.selected === (n.id === selectedNodeId) ? n : { ...n, selected: n.id === selectedNodeId }
      )
    );
  }, [selectedNodeId, setNodes]);

  useEffect(() => {
    setEdges((prev) =>
      prev.map((e) => {
        const isSel = e.id === selectedEdgeId;
        if (e.selected === isSel) return e;
        const tone = e.data?.tone;
        const markerColor = isSel
          ? "var(--zf-accent)"
          : tone === "error"
          ? "var(--zf-err)"
          : tone === "end"
          ? "var(--zf-ok)"
          : tone === "branch"
          ? "var(--zf-warn)"
          : "var(--zf-border-strong)";
        return {
          ...e,
          selected: isSel,
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color: markerColor,
            width: 16,
            height: 16,
          },
        };
      })
    );
  }, [selectedEdgeId, setEdges]);

  const handleNodesChange = useCallback(
    (changes: NodeChange<Node<StudioFlowNodeData>>[]) => {
      for (const ch of changes) {
        if (ch.type === "position" && ch.position) {
          positionsRef.current[posKey(scopePath, ch.id)] = {
            x: ch.position.x,
            y: ch.position.y,
          };
        }
      }
      onNodesChange(changes);
    },
    [onNodesChange, scopePath]
  );

  const updateDoc = useCallback(
    (mutator: (doc: StudioWorkflowDoc) => void) => {
      const doc = parseDoc();
      if (!doc) return;
      mutator(doc);
      const nextYaml = yaml.dump(doc, { lineWidth: 100 });
      setYamlText(nextYaml);
      syncGraphFromYaml(nextYaml, scopePath);
    },
    [parseDoc, scopePath, syncGraphFromYaml]
  );

  const updateScope = useCallback(
    (
      mutator: (
        nodes: StudioNodeData[],
        edges: StudioEdgeData[]
      ) => { nodes: StudioNodeData[]; edges: StudioEdgeData[] }
    ) => {
      updateDoc((doc) => {
        applyScopeGraph(doc, scopePath, mutator);
      });
    },
    [updateDoc, scopePath]
  );

  const handleEdgesChange = useCallback(
    (changes: EdgeChange<Edge<StudioFlowEdgeData>>[]) => {
      const removedIds = changes.filter((c) => c.type === "remove").map((c) => c.id);
      if (removedIds.length > 0) {
        if (selectedEdgeId && removedIds.includes(selectedEdgeId)) {
          setSelectedEdgeId(null);
        }
        updateScope((sn, se) => ({
          nodes: sn,
          edges: se.filter((e) => !removedIds.includes(e.id)),
        }));
      }
      onEdgesChange(changes);
    },
    [onEdgesChange, selectedEdgeId, updateScope]
  );

  const autoTopologicalLayout = () => {
    const doc = parseDoc();
    if (!doc) return;
    const container = getScopeContainer(doc, scopePath);
    if (!container) return;
    const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
      container.nodes,
      container.edges
    );

    const measuredSizes: Record<string, NodeDimensions> = {};
    for (const rfNode of nodes) {
      if (rfNode.measured?.width && rfNode.measured?.height) {
        measuredSizes[rfNode.id] = {
          width: rfNode.measured.width,
          height: rfNode.measured.height,
        };
      }
    }

    const computed = computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges, {
      measuredSizes,
    });
    const nextPositions: Record<string, { x: number; y: number }> = { ...positionsRef.current };
    for (const n of scopeNodes) {
      if (computed[n.id]) {
        nextPositions[posKey(scopePath, n.id)] = computed[n.id];
      }
    }
    positionsRef.current = nextPositions;
    syncGraphFromYaml(yamlText, scopePath, nextPositions);
    scheduleFitView(260);
  };

  const openNewCanvasModal = () => {
    const existingIds = new Set(marketEntries.map((m) => m.id));
    const currentId = parseDoc()?.id;
    if (currentId) existingIds.add(currentId);
    let candidate = "new-workflow";
    let n = 1;
    while (existingIds.has(candidate)) {
      n += 1;
      candidate = `new-workflow-${n}`;
    }
    setNewWfName(n === 1 ? "新建工作流" : `新建工作流 ${n}`);
    setNewWfId(candidate);
    setNewWfVersion("1.0.0");
    setNewWfPreset("blank");
    setNewCanvasOpen(true);
  };

  const handleCreateNewCanvas = () => {
    const cleanId = newWfId.trim();
    const cleanName = newWfName.trim() || "新建工作流";
    const cleanVer = newWfVersion.trim() || "1.0.0";
    if (!SLUG_REGEX.test(cleanId)) return;

    const freshYaml = buildNewWorkflowYaml({
      id: cleanId,
      name: cleanName,
      version: cleanVer,
      preset: newWfPreset,
    });
    positionsRef.current = {};
    setScopePath([]);
    setSelectedNodeId(null);
    setSelectedEdgeId(null);
    setLoadEntryKey("");
    setYamlText(freshYaml);
    syncGraphFromYaml(freshYaml, []);
    setNewCanvasOpen(false);
    toast.ok(`已新建「${cleanName}」`);
    scheduleFitView(0);
  };

  const handleLoadFromMarket = async (entryVal: string) => {
    setLoadEntryKey(entryVal);
    if (!entryVal) return;
    const [id, version] = entryVal.split("@");
    const [loadedYaml, layoutJson] = await Promise.all([
      api.marketGetYaml(id, version),
      api.marketGetLayout(id, version).catch(() => null),
    ]);
    let parsedPos: Record<string, { x: number; y: number }> | undefined;
    if (layoutJson) {
      try {
        const parsed = JSON.parse(layoutJson) as {
          nodes?: Record<string, { x: number; y: number }>;
        };
        if (parsed.nodes) {
          parsedPos = parsed.nodes;
          positionsRef.current = parsed.nodes;
        }
      } catch {
        // ignore invalid layout json
      }
    } else {
      positionsRef.current = {};
    }
    setScopePath([]);
    setSelectedNodeId(null);
    setSelectedEdgeId(null);
    setYamlText(loadedYaml);
    syncGraphFromYaml(loadedYaml, [], parsedPos);
    toast.ok(`已载入 ${id}@${version}`);
    scheduleFitView(0);
  };

  const deleteNode = (nodeId: string) => {
    updateScope((sn, se) => {
      const target = sn.find((n) => n.id === nodeId);
      if (!target) return { nodes: sn, edges: se };
      const kind = inferNodeKind(target);
      if (kind === "start" || kind === "end") return { nodes: sn, edges: se };
      return {
        nodes: sn
          .filter((n) => n.id !== nodeId)
          .map((n) => ({
            ...n,
            depends_on: n.depends_on?.filter((d) => d !== nodeId),
          })),
        edges: se.filter((e) => e.source !== nodeId && e.target !== nodeId),
      };
    });
    delete positionsRef.current[posKey(scopePath, nodeId)];
    setSelectedNodeId(null);
    setInspectorTab("props");
  };

  const deleteEdge = (edgeId: string) => {
    updateScope((sn, se) => ({
      nodes: sn,
      edges: se.filter((e) => e.id !== edgeId),
    }));
    setSelectedEdgeId(null);
  };

  const mutateSelectedEdge = (fn: (edge: StudioEdgeData) => void) => {
    if (!selectedEdgeId) return;
    updateScope((sn, se) => ({
      nodes: sn,
      edges: se.map((e) => {
        if (e.id !== selectedEdgeId) return e;
        const copy: StudioEdgeData = { ...e };
        fn(copy);
        return copy;
      }),
    }));
  };

  const onConnect = (conn: Connection) => {
    if (!conn.source || !conn.target || conn.source === conn.target) return;
    const doc = parseDoc();
    if (!doc) return;
    const container = getScopeContainer(doc, scopePath);
    if (!container) return;
    const { nodes: scopeNodes } = ensureScopeControlNodes(container.nodes, container.edges);
    const srcNode = scopeNodes.find((n) => n.id === conn.source);
    const tgtNode = scopeNodes.find((n) => n.id === conn.target);
    if (!srcNode || !tgtNode) return;
    if (inferNodeKind(srcNode) === "end" || inferNodeKind(tgtNode) === "start") {
      toast.warn("不能从结束连出，或连向开始");
      return;
    }
    const sourceOutput = conn.sourceHandle || "next";
    updateScope((sn, se) => {
      const dup = se.some(
        (e) =>
          e.source === conn.source &&
          (e.source_output || "next") === sourceOutput &&
          e.target === conn.target
      );
      if (dup) return { nodes: sn, edges: se };
      const nextEdge: StudioEdgeData = {
        id: `e-${conn.source}-${sourceOutput}-${conn.target}-${Date.now().toString(36).slice(-4)}`,
        source: conn.source!,
        source_output: sourceOutput,
        target: conn.target!,
      };
      return { nodes: sn, edges: [...se, nextEdge] };
    });
  };

  const addNode = (kind: "task" | "workflow") => {
    updateScope((sn, se) => {
      const workCount = sn.filter((n) => {
        const k = inferNodeKind(n);
        return k !== "start" && k !== "end";
      }).length;
      const order = workCount + 1;
      const prefix = kind === "workflow" ? "subflow" : "node";
      let id = `${prefix}-${order}`;
      let suffix = order;
      while (sn.some((n) => n.id === id)) {
        suffix += 1;
        id = `${prefix}-${suffix}`;
      }
      const newNode: StudioNodeData =
        kind === "workflow"
          ? {
              id,
              order,
              name: `子工作流 ${order}`,
              kind: "workflow",
              dynamic: false,
              outputs: defaultOutputsForKind("workflow"),
              workflow: {
                orchestrator: { agent: "zf.core/orchestrator" },
                nodes: [
                  { id: "start", order: 0, name: "开始", kind: "start" },
                  { id: "task-1", order: 1, name: "子任务 1", kind: "task", agent: "zf.core/worker" },
                  { id: "end", order: 99, name: "结束", kind: "end" },
                ],
                edges: [
                  { id: `es-${order}-1`, source: "start", source_output: "next", target: "task-1" },
                  { id: `es-${order}-2`, source: "task-1", source_output: "next", target: "end" },
                ],
              },
            }
          : {
              id,
              order,
              name: `新节点 ${order}`,
              kind: "task",
              dynamic: false,
              outputs: defaultOutputsForKind("task"),
              agent: "zf.core/worker",
            };

      // Place newly added node cleanly without overlapping existing cards
      const existingCoords = sn
        .map((n) => positionsRef.current[posKey(scopePath, n.id)])
        .filter((p): p is { x: number; y: number } => Boolean(p));
      if (existingCoords.length > 0) {
        const maxX = Math.max(...existingCoords.map((p) => p.x));
        const minY = Math.min(...existingCoords.map((p) => p.y));
        positionsRef.current[posKey(scopePath, id)] = {
          x: Math.round(maxX + 280),
          y: Math.round(minY + 90),
        };
      }

      const endIdx = sn.findIndex((n) => inferNodeKind(n) === "end");
      const nextNodes = [...sn];
      if (endIdx >= 0) {
        nextNodes.splice(endIdx, 0, newNode);
      } else {
        nextNodes.push(newNode);
      }
      setSelectedNodeId(id);
      setSelectedEdgeId(null);
      setInspectorTab("props");
      return { nodes: nextNodes, edges: se };
    });
  };

  const mutateSelectedNode = (
    fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
  ) => {
    if (!selectedNodeId) return;
    updateScope((sn, se) => {
      let nextEdges = se;
      const nextNodes = sn.map((n) => {
        if (n.id !== selectedNodeId) return n;
        const copy: StudioNodeData = {
          ...n,
          outputs: n.outputs ? n.outputs.map((p) => ({ ...p })) : undefined,
        };
        const updatedEdges = fn(copy, nextEdges);
        if (updatedEdges) {
          nextEdges = updatedEdges;
        }
        return copy;
      });
      return { nodes: nextNodes, edges: nextEdges };
    });
  };

  const handleValidate = async () => {
    const res = await api.validateWorkflowYaml(yamlText);
    if (res.valid) {
      toast.ok(`校验通过 · ${res.id}@${res.version}（${res.node_count} 节点）`);
    } else {
      toast.err(`校验失败：${res.error}`);
    }
  };

  const handlePublish = async () => {
    const doc = parseDoc();
    if (!doc) {
      toast.err("YAML 语法无效");
      return;
    }
    const res = await api.validateWorkflowYaml(yamlText);
    if (!res.valid) {
      toast.err(`校验失败：${res.error}`);
      return;
    }

    const layoutObj = {
      schema: "zeroflow-layout/v1",
      nodes: Object.fromEntries(
        Object.entries(positionsRef.current).map(([k, pos]) => [
          k,
          { x: pos.x, y: pos.y, collapsed: false },
        ])
      ),
    };
    const entry = await api.marketPublishFromYaml(
      doc.id,
      doc.name,
      doc.version,
      doc.description ?? "",
      ["studio"],
      yamlText,
      JSON.stringify(layoutObj, null, 2)
    );
    await onPublished();
    toast.ok(`已发布 ${entry.id}@${entry.version}`);
  };

  const doc = parseDoc();
  const scopeContainer = doc ? getScopeContainer(doc, scopePath) : null;
  const activeScope = scopeContainer
    ? ensureScopeControlNodes(scopeContainer.nodes, scopeContainer.edges)
    : null;
  const activeNode = activeScope?.nodes.find((n) => n.id === selectedNodeId) ?? null;
  const activeKind = activeNode ? inferNodeKind(activeNode) : null;
  const activeEdge = activeScope?.edges.find((e) => e.id === selectedEdgeId) ?? null;
  const activeEdgeSource = activeEdge
    ? activeScope?.nodes.find((n) => n.id === activeEdge.source) ?? null
    : null;
  const activeEdgeTarget = activeEdge
    ? activeScope?.nodes.find((n) => n.id === activeEdge.target) ?? null
    : null;
  const activeEdgeSourceOutputs = activeEdgeSource
    ? activeEdgeSource.outputs && activeEdgeSource.outputs.length > 0
      ? activeEdgeSource.outputs
      : defaultOutputsForKind(inferNodeKind(activeEdgeSource))
    : [];

  const resolveRuntimeForNode = (node: StudioNodeData | null): RuntimeView | null => {
    if (!node) return null;
    const nodeAgent = agents.find((a) => a.id === node.agent);
    const effRtId = node.runtime || nodeAgent?.runtime_id || doc?.shared?.runtime || "";
    return runtimeConfigs.find((r) => r.runtime_id === effRtId) ?? null;
  };

  const nodeRt = resolveRuntimeForNode(activeNode);
  const nodeModels = nodeRt?.scan?.models ?? [];
  const nodeSelectedModelObj = nodeModels.find((m) => m.id === activeNode?.model) ?? null;
  const nodeDefaultModelObj =
    nodeModels.find((m) => m.id === nodeRt?.default_model) ??
    nodeModels.find((m) => m.is_default) ??
    nodeModels[0] ??
    null;
  const nodeEfforts =
    (nodeSelectedModelObj ?? nodeDefaultModelObj)?.supported_reasoning_efforts ?? [];

  const orchRt =
    runtimeConfigs.find((r) => r.runtime_id === (doc?.orchestrator?.runtime ?? "")) ?? null;
  const orchModels = orchRt?.scan?.models ?? [];
  const orchModelObj =
    orchModels.find((m) => m.id === doc?.orchestrator?.model) ??
    orchModels.find((m) => m.id === orchRt?.default_model) ??
    orchModels.find((m) => m.is_default) ??
    orchModels[0] ??
    null;
  const orchEfforts = orchModelObj?.supported_reasoning_efforts ?? [];

  const sharedRt =
    runtimeConfigs.find((r) => r.runtime_id === (doc?.shared?.runtime ?? "")) ?? null;
  const sharedModels = sharedRt?.scan?.models ?? [];
  const sharedModelObj =
    sharedModels.find((m) => m.id === doc?.shared?.model) ??
    sharedModels.find((m) => m.id === sharedRt?.default_model) ??
    sharedModels.find((m) => m.is_default) ??
    sharedModels[0] ??
    null;
  const sharedEfforts = sharedModelObj?.supported_reasoning_efforts ?? [];

  const newWfIdValid = SLUG_REGEX.test(newWfId.trim());

  const parentStudioScopeLabel =
    scopePath.length <= 1
      ? doc?.name || doc?.id || "主流程"
      : scopeContainer?.breadcrumbs[scopeContainer.breadcrumbs.length - 2]?.name ??
        scopePath[scopePath.length - 2];

  const handleBackToParentScope = () => {
    setScopePath((prev) => prev.slice(0, -1));
    setSelectedNodeId(null);
    setSelectedEdgeId(null);
    scheduleFitView();
  };

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--zf-gap)",
        flex: 1,
        minHeight: 0,
      }}
    >
      <div className="zf-view-header">
        <div className="zf-view-actions">
          <Button variant="secondary" size="sm" onClick={openNewCanvasModal}>
            <FilePlus2 size={14} /> 新建画布
          </Button>
          <Button variant="secondary" size="sm" onClick={() => addNode("task")}>
            <Plus size={14} /> 节点
          </Button>
          <Button variant="secondary" size="sm" onClick={() => addNode("workflow")}>
            <FolderTree size={14} /> 工作流
          </Button>
          <Button variant="secondary" size="sm" onClick={autoTopologicalLayout}>
            <LayoutGrid size={14} /> 自动布局
          </Button>
          <div style={{ width: 210 }}>
            <Select
              className="zf-studio-template-select"
              value={loadEntryKey}
              onChange={(e) => void handleLoadFromMarket(e.target.value)}
            >
              <option value="">模板...</option>
              {marketEntries.map((m) => (
                <option key={`${m.id}@${m.version}`} value={`${m.id}@${m.version}`}>
                  {m.name} ({m.version})
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div className="zf-view-actions">
          <Button variant="secondary" size="sm" onClick={() => void handleValidate()}>
            <Check size={14} /> 校验
          </Button>
          <Button variant="primary" size="sm" onClick={() => void handlePublish()}>
            <Upload size={14} /> 发布
          </Button>
        </div>
      </div>

      <div className="zf-studio-grid">
        <Panel>
          <div className="zf-studio-canvas">
            {scopePath.length > 0 && (
              <button
                type="button"
                className="zf-topo-back-parent-btn"
                title={`返回上一级（${parentStudioScopeLabel}）`}
                onClick={handleBackToParentScope}
              >
                <CornerUpLeft size={13} />
                <span>返回上一级</span>
              </button>
            )}
            <ReactFlow
              colorMode={resolvedMode}
              nodes={nodes}
              edges={edges}
              nodeTypes={NODE_TYPES}
              edgeTypes={EDGE_TYPES}
              onNodesChange={handleNodesChange}
              onEdgesChange={handleEdgesChange}
              onConnect={onConnect}
              onNodeClick={(_, n) => {
                setSelectedNodeId(n.id);
                setSelectedEdgeId(null);
                setInspectorTab("props");
              }}
              onEdgeClick={(_, edge) => {
                setSelectedEdgeId(edge.id);
                setSelectedNodeId(null);
                setInspectorTab("props");
              }}
              onNodeDoubleClick={(_, n) => {
                if (n.data.kind === "workflow") {
                  enterSubworkflow(n.id);
                }
              }}
              onPaneClick={() => {
                setSelectedNodeId(null);
                setSelectedEdgeId(null);
              }}
              onInit={(instance) => {
                rfInstanceRef.current = instance;
                scheduleFitView(0);
              }}
              fitView
              fitViewOptions={{ padding: 0.2 }}
              minZoom={0.25}
              maxZoom={1.6}
            >
              <Background
                variant={BackgroundVariant.Dots}
                gap={18}
                size={1.2}
                color="var(--zf-border-default)"
              />
              <Controls />
            </ReactFlow>
          </div>
        </Panel>

        <Panel>
          <PanelHeader>
            <SegmentedControl<"props" | "shared" | "yaml">
              fullWidth
              value={inspectorTab}
              onChange={setInspectorTab}
              options={[
                {
                  value: "props",
                  label: activeEdge ? "连线" : activeNode ? "节点" : "属性",
                  icon: activeEdge ? <GitBranch size={12} /> : <SlidersHorizontal size={12} />,
                },
                {
                  value: "shared",
                  label: "工作流",
                  icon: <Layers size={12} />,
                },
                {
                  value: "yaml",
                  label: "YAML",
                  icon: <Code2 size={12} />,
                },
              ]}
            />
          </PanelHeader>

          <PanelBody>
            {inspectorTab === "props" ? (
              activeEdge ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <Badge variant="neutral">连线</Badge>
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 5,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-secondary)",
                      }}
                    >
                      <span>{activeEdgeSource?.name || activeEdge.source}</span>
                      <ArrowRight size={11} style={{ color: "var(--zf-text-faint)" }} />
                      <span>{activeEdgeTarget?.name || activeEdge.target}</span>
                    </span>
                  </div>

                  {activeEdgeSourceOutputs.length > 0 && (
                    <Field label="起点出口">
                      <Select
                        value={activeEdge.source_output || "next"}
                        onChange={(e) => {
                          const val = e.target.value;
                          mutateSelectedEdge((edge) => {
                            edge.source_output = val;
                          });
                        }}
                      >
                        {activeEdgeSourceOutputs.map((p) => (
                          <option key={p.id} value={p.id}>
                            {p.label || p.id} ({p.id})
                          </option>
                        ))}
                      </Select>
                    </Field>
                  )}

                  <Field label="连线名称" hint="留空不显示">
                    <Input
                      value={activeEdge.label ?? ""}
                      placeholder="留空不显示"
                      onChange={(e) => {
                        const raw = e.target.value;
                        mutateSelectedEdge((edge) => {
                          edge.label = raw.trim() ? raw : undefined;
                        });
                      }}
                    />
                  </Field>

                  <div style={{ paddingTop: 6 }}>
                    <Button
                      variant="danger"
                      size="sm"
                      onClick={() => deleteEdge(activeEdge.id)}
                    >
                      <Trash2 size={14} /> 删除连线
                    </Button>
                  </div>
                </div>
              ) : activeNode && activeKind ? (
                activeKind === "start" || activeKind === "end" ? (
                  <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <Badge variant={activeKind === "start" ? "info" : "ok"}>
                        {activeKind === "start" ? "开始" : "结束"}
                      </Badge>
                      <span
                        style={{
                          fontSize: "var(--zf-text-xs)",
                          color: "var(--zf-text-muted)",
                        }}
                      >
                        {activeKind === "start" ? "流程入口" : "流程出口"}
                      </span>
                    </div>
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <Badge variant={activeKind === "workflow" ? "info" : "neutral"}>
                        {activeKind === "workflow" ? "工作流" : "节点"}
                      </Badge>
                      <code
                        className="zf-mono"
                        style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                      >
                        {activeNode.id}
                      </code>
                    </div>

                    <Field label="名称">
                      <Input
                        value={activeNode.name}
                        onChange={(e) => {
                          const val = e.target.value;
                          mutateSelectedNode((t) => {
                            t.name = val;
                          });
                        }}
                      />
                    </Field>

                    <label
                      title="允许运行时由 Agent 动态拆分为子节点"
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-primary)",
                        cursor: "pointer",
                      }}
                    >
                      <input
                        type="checkbox"
                        checked={Boolean(activeNode.dynamic)}
                        onChange={(e) => {
                          const checked = e.target.checked;
                          mutateSelectedNode((t) => {
                            t.dynamic = checked;
                          });
                        }}
                      />
                      动态拆分
                    </label>

                    {activeNode.dynamic && (
                      <label
                        style={{
                          display: "flex",
                          alignItems: "center",
                          gap: 8,
                          fontSize: "var(--zf-text-xs)",
                          color: "var(--zf-text-secondary)",
                          cursor: "pointer",
                        }}
                      >
                        <input
                          type="checkbox"
                          checked={activeNode.constraints?.approve_plan_before_expand ?? false}
                          onChange={(e) => {
                            const checked = e.target.checked;
                            mutateSelectedNode((t) => {
                              t.constraints = t.constraints ?? {};
                              t.constraints.approve_plan_before_expand = checked;
                            });
                          }}
                        />
                        拆分前审批
                      </label>
                    )}

                    {activeKind === "workflow" && (
                      <>
                        <Field label="子工作流编排 Agent">
                          <Select
                            value={activeNode.workflow?.orchestrator?.agent ?? "zf.core/orchestrator"}
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.workflow = t.workflow ?? { nodes: [], edges: [] };
                                t.workflow.orchestrator = {
                                  ...(t.workflow.orchestrator ?? { agent: "zf.core/orchestrator" }),
                                  agent: val || "zf.core/orchestrator",
                                };
                              });
                            }}
                          >
                            {activeNode.workflow?.orchestrator?.agent &&
                              !agents.some(
                                (a) => a.id === activeNode.workflow?.orchestrator?.agent
                              ) && (
                                <option value={activeNode.workflow.orchestrator.agent}>
                                  {activeNode.workflow.orchestrator.agent}
                                </option>
                              )}
                            {agents.map((a) => (
                              <option key={a.id} value={a.id}>
                                {a.name} ({a.id})
                              </option>
                            ))}
                          </Select>
                        </Field>

                        <Field label="编排 Runtime">
                          <Select
                            value={activeNode.workflow?.orchestrator?.runtime ?? ""}
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.workflow = t.workflow ?? { nodes: [], edges: [] };
                                t.workflow.orchestrator = {
                                  ...(t.workflow.orchestrator ?? { agent: "zf.core/orchestrator" }),
                                  runtime: val || undefined,
                                  model: undefined,
                                  reasoning_effort: undefined,
                                };
                              });
                            }}
                          >
                            <option value="">跟随顶层编排默认</option>
                            {runtimeConfigs
                              .filter(
                                (rt) =>
                                  rt.enabled ||
                                  rt.runtime_id === (activeNode.workflow?.orchestrator?.runtime ?? "")
                              )
                              .map((rt) => (
                                <option
                                  key={rt.runtime_id}
                                  value={rt.runtime_id}
                                  disabled={!rt.enabled}
                                >
                                  {rt.display_name} ({rt.runtime_id})
                                  {rt.enabled ? "" : " [已禁用]"}
                                </option>
                              ))}
                          </Select>
                        </Field>
                      </>
                    )}

                    {activeKind === "task" && (
                      <>
                        <Field label="Agent">
                          <Select
                            value={activeNode.agent ?? ""}
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.agent = val || undefined;
                              });
                            }}
                          >
                            <option value="">未指定</option>
                            {activeNode.agent &&
                              !agents.some((a) => a.id === activeNode.agent) && (
                                <option value={activeNode.agent}>{activeNode.agent}</option>
                              )}
                            {agents.map((a) => (
                              <option key={a.id} value={a.id}>
                                {a.name} ({a.id})
                              </option>
                            ))}
                          </Select>
                        </Field>

                        <Field label="Runtime">
                          <Select
                            value={activeNode.runtime ?? ""}
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.runtime = val || undefined;
                                t.model = undefined;
                                t.reasoning_effort = undefined;
                              });
                            }}
                          >
                            <option value="">跟随默认</option>
                            {runtimeConfigs
                              .filter((rt) => rt.enabled || rt.runtime_id === (activeNode.runtime ?? ""))
                              .map((rt) => (
                                <option
                                  key={rt.runtime_id}
                                  value={rt.runtime_id}
                                  disabled={!rt.enabled}
                                >
                                  {rt.display_name} ({rt.runtime_id})
                                  {rt.enabled ? "" : " [已禁用]"}
                                </option>
                              ))}
                          </Select>
                        </Field>

                        <Field label="模型">
                          <Select
                            value={activeNode.model ?? ""}
                            disabled={!nodeRt && !activeNode.model}
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.model = val || undefined;
                                t.reasoning_effort = undefined;
                              });
                            }}
                          >
                            <option value="">跟随默认</option>
                            {activeNode.model &&
                              !nodeModels.some((m) => m.id === activeNode.model) && (
                                <option value={activeNode.model}>{activeNode.model}</option>
                              )}
                            {nodeModels.map((m) => (
                              <option key={m.id} value={m.id}>
                                {m.display_name} ({m.id})
                              </option>
                            ))}
                          </Select>
                        </Field>

                        {nodeEfforts.length > 0 && (
                          <Field label="思考等级">
                            <Select
                              value={activeNode.reasoning_effort ?? ""}
                              onChange={(e) => {
                                const val = e.target.value;
                                mutateSelectedNode((t) => {
                                  t.reasoning_effort = val || undefined;
                                });
                              }}
                            >
                              <option value="">跟随默认</option>
                              {nodeEfforts.map((eff) => (
                                <option key={eff} value={eff}>
                                  {eff}
                                </option>
                              ))}
                            </Select>
                          </Field>
                        )}

                        <Field label="提示词">
                          <Textarea
                            rows={2}
                            value={activeNode.prompt_brief ?? ""}
                            placeholder="可选指令"
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.prompt_brief = val || undefined;
                              });
                            }}
                          />
                        </Field>

                        <Field label="Skills">
                          <div className="zf-picker-grid">
                            {sharedSkills.map((sk) => {
                              const checked = (activeNode.skills ?? []).includes(sk.id);
                              return (
                                <button
                                  key={sk.id}
                                  type="button"
                                  className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                                  onClick={() =>
                                    mutateSelectedNode((t) => {
                                      t.skills = toggleArrayItem(t.skills, sk.id);
                                    })
                                  }
                                >
                                  <span
                                    style={{
                                      width: 14,
                                      height: 14,
                                      marginTop: 2,
                                      borderRadius: 4,
                                      border: "1px solid var(--zf-border-strong)",
                                      display: "inline-flex",
                                      alignItems: "center",
                                      justifyContent: "center",
                                      background: checked ? "var(--zf-accent)" : "transparent",
                                      color: "var(--zf-accent-fg)",
                                      flexShrink: 0,
                                    }}
                                  >
                                    {checked && <Check size={10} />}
                                  </span>
                                  <span
                                    style={{
                                      display: "flex",
                                      flexDirection: "column",
                                      gap: 1,
                                      minWidth: 0,
                                    }}
                                  >
                                    <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                      {sk.name}
                                    </strong>
                                    <code
                                      className="zf-mono"
                                      style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}
                                    >
                                      {sk.id}
                                    </code>
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        </Field>

                        <Field label="MCP">
                          <div className="zf-picker-grid">
                            {sharedMcps.map((mcp) => {
                              const locked = mcp.id === "zeroflow-core";
                              const checked = locked || (activeNode.mcp ?? []).includes(mcp.id);
                              return (
                                <button
                                  key={mcp.id}
                                  type="button"
                                  className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                                  onClick={() => {
                                    if (locked) return;
                                    mutateSelectedNode((t) => {
                                      t.mcp = toggleArrayItem(t.mcp, mcp.id);
                                    });
                                  }}
                                >
                                  <span
                                    style={{
                                      width: 14,
                                      height: 14,
                                      marginTop: 2,
                                      borderRadius: 4,
                                      border: "1px solid var(--zf-border-strong)",
                                      display: "inline-flex",
                                      alignItems: "center",
                                      justifyContent: "center",
                                      background: checked ? "var(--zf-accent)" : "transparent",
                                      color: "var(--zf-accent-fg)",
                                      flexShrink: 0,
                                    }}
                                  >
                                    {locked ? (
                                      <Lock size={9} />
                                    ) : checked ? (
                                      <Check size={10} />
                                    ) : null}
                                  </span>
                                  <span
                                    style={{
                                      display: "flex",
                                      flexDirection: "column",
                                      gap: 1,
                                      minWidth: 0,
                                    }}
                                  >
                                    <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                      {mcp.name}
                                    </strong>
                                    <code
                                      className="zf-mono"
                                      style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}
                                    >
                                      {mcp.id}
                                    </code>
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        </Field>

                        <Field label="CLI">
                          <Input
                            value={(activeNode.cli ?? []).join(", ")}
                            placeholder="逗号分隔"
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                t.cli = parseCommaCli(val);
                              });
                            }}
                          />
                        </Field>
                      </>
                    )}

                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 6,
                        paddingTop: 6,
                        borderTop: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                        }}
                      >
                        <strong
                          style={{
                            fontSize: "var(--zf-text-xs)",
                            color: "var(--zf-text-secondary)",
                          }}
                        >
                          出口
                        </strong>
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() =>
                            mutateSelectedNode((t) => {
                              const list =
                                t.outputs && t.outputs.length > 0
                                  ? [...t.outputs]
                                  : defaultOutputsForKind(activeKind);
                              const idx = list.length + 1;
                              const pid = list.some((p) => p.id === "error")
                                ? `branch-${idx}`
                                : "error";
                              list.push({
                                id: pid,
                                kind: pid === "error" ? "error" : "branch",
                                label: pid === "error" ? "异常" : `分支 ${idx}`,
                              });
                              t.outputs = list;
                            })
                          }
                        >
                          <Plus size={12} /> 添加
                        </Button>
                      </div>

                      {(activeNode.outputs && activeNode.outputs.length > 0
                        ? activeNode.outputs
                        : defaultOutputsForKind(activeKind)
                      ).map((port, idx, arr) => (
                        <div
                          key={`${idx}-${port.kind}`}
                          style={{
                            display: "grid",
                            gridTemplateColumns: "78px 82px 1fr auto",
                            gap: 4,
                            alignItems: "center",
                          }}
                        >
                          <Input
                            value={port.id}
                            placeholder="id"
                            onChange={(e) => {
                              const nextId = e.target.value.trim() || port.id;
                              const prevId = port.id;
                              mutateSelectedNode((t, curEdges) => {
                                const list = t.outputs
                                  ? [...t.outputs]
                                  : defaultOutputsForKind(activeKind);
                                if (list[idx]) list[idx].id = nextId;
                                t.outputs = list;
                                if (prevId !== nextId) {
                                  return curEdges.map((edge) =>
                                    edge.source === t.id &&
                                    (edge.source_output || "next") === prevId
                                      ? { ...edge, source_output: nextId }
                                      : edge
                                  );
                                }
                              });
                            }}
                          />
                          <Select
                            value={port.kind}
                            onChange={(e) => {
                              const val = e.target.value as OutputKind;
                              mutateSelectedNode((t) => {
                                const list = t.outputs
                                  ? [...t.outputs]
                                  : defaultOutputsForKind(activeKind);
                                if (list[idx]) list[idx].kind = val;
                                t.outputs = list;
                              });
                            }}
                          >
                            <option value="next">next</option>
                            <option value="error">error</option>
                            <option value="end">end</option>
                            <option value="branch">branch</option>
                          </Select>
                          <Input
                            value={port.label}
                            placeholder="名称"
                            onChange={(e) => {
                              const val = e.target.value;
                              mutateSelectedNode((t) => {
                                const list = t.outputs
                                  ? [...t.outputs]
                                  : defaultOutputsForKind(activeKind);
                                if (list[idx]) list[idx].label = val;
                                t.outputs = list;
                              });
                            }}
                          />
                          {arr.length > 1 && (
                            <Button
                              variant="ghost"
                              size="icon"
                              title="删除出口"
                              aria-label="删除出口"
                              onClick={() =>
                                mutateSelectedNode((t, curEdges) => {
                                  const removedId = port.id;
                                  const list = (
                                    t.outputs ?? defaultOutputsForKind(activeKind)
                                  ).filter((_, i) => i !== idx);
                                  t.outputs = list;
                                  return curEdges.filter(
                                    (edge) =>
                                      !(
                                        edge.source === t.id &&
                                        (edge.source_output || "next") === removedId
                                      )
                                  );
                                })
                              }
                            >
                              <Trash2 size={12} />
                            </Button>
                          )}
                        </div>
                      ))}
                    </div>

                    <div style={{ paddingTop: 6 }}>
                      <Button variant="danger" size="sm" onClick={() => deleteNode(activeNode.id)}>
                        <Trash2 size={14} /> 删除节点
                      </Button>
                    </div>
                  </div>
                )
              ) : (
                <EmptyState icon={<SlidersHorizontal size={18} />} title="选择节点或连线" />
              )
            ) : inspectorTab === "shared" ? (
              doc ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <strong
                    style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                  >
                    基本信息
                  </strong>

                  <Field label="名称">
                    <Input
                      value={doc.name ?? ""}
                      onChange={(e) => {
                        const val = e.target.value;
                        updateDoc((d) => {
                          d.name = val;
                        });
                      }}
                    />
                  </Field>

                  <div className="zf-form-grid-2">
                    <Field label="ID">
                      <Input
                        className="zf-mono"
                        value={doc.id ?? ""}
                        onChange={(e) => {
                          const val = e.target.value.trim();
                          updateDoc((d) => {
                            d.id = val;
                          });
                        }}
                      />
                    </Field>
                    <Field label="版本">
                      <Input
                        className="zf-mono"
                        value={doc.version ?? ""}
                        onChange={(e) => {
                          const val = e.target.value.trim();
                          updateDoc((d) => {
                            d.version = val;
                          });
                        }}
                      />
                    </Field>
                  </div>

                  <Field label="描述">
                    <Input
                      value={doc.description ?? ""}
                      placeholder="可选"
                      onChange={(e) => {
                        const val = e.target.value;
                        updateDoc((d) => {
                          d.description = val || undefined;
                        });
                      }}
                    />
                  </Field>

                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      paddingTop: 10,
                      borderTop: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <strong
                      style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                    >
                      编排者
                    </strong>

                    <Field label="Agent">
                      <Select
                        value={doc.orchestrator?.agent ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                            d.orchestrator.agent = e.target.value || "orchestrator";
                          })
                        }
                      >
                        {doc.orchestrator?.agent &&
                          !agents.some((a) => a.id === doc.orchestrator.agent) && (
                            <option value={doc.orchestrator.agent}>{doc.orchestrator.agent}</option>
                          )}
                        {agents.map((a) => (
                          <option key={a.id} value={a.id}>
                            {a.name} ({a.id})
                          </option>
                        ))}
                      </Select>
                    </Field>

                    <Field label="Runtime">
                      <Select
                        value={doc.orchestrator?.runtime ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                            d.orchestrator.runtime = e.target.value || undefined;
                            d.orchestrator.model = undefined;
                            d.orchestrator.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {runtimeConfigs
                          .filter(
                            (rt) =>
                              rt.enabled || rt.runtime_id === (doc.orchestrator?.runtime ?? "")
                          )
                          .map((rt) => (
                            <option
                              key={rt.runtime_id}
                              value={rt.runtime_id}
                              disabled={!rt.enabled}
                            >
                              {rt.display_name} ({rt.runtime_id})
                              {rt.enabled ? "" : " [已禁用]"}
                            </option>
                          ))}
                      </Select>
                    </Field>

                    <Field label="模型">
                      <Select
                        value={doc.orchestrator?.model ?? ""}
                        disabled={!orchRt && !doc.orchestrator?.model}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                            d.orchestrator.model = e.target.value || undefined;
                            d.orchestrator.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {doc.orchestrator?.model &&
                          !orchModels.some((m) => m.id === doc.orchestrator.model) && (
                            <option value={doc.orchestrator.model}>{doc.orchestrator.model}</option>
                          )}
                        {orchModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.display_name} ({m.id})
                          </option>
                        ))}
                      </Select>
                    </Field>

                    {orchEfforts.length > 0 && (
                      <Field label="思考等级">
                        <Select
                          value={doc.orchestrator?.reasoning_effort ?? ""}
                          onChange={(e) =>
                            updateDoc((d) => {
                              d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                              d.orchestrator.reasoning_effort = e.target.value || undefined;
                            })
                          }
                        >
                          <option value="">跟随默认</option>
                          {orchEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {eff}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    )}
                  </div>

                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      paddingTop: 10,
                      borderTop: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <strong
                      style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                    >
                      全局共享
                    </strong>

                    <Field label="Runtime">
                      <Select
                        value={doc.shared?.runtime ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.runtime = e.target.value || undefined;
                            d.shared.model = undefined;
                            d.shared.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随项目</option>
                        {runtimeConfigs
                          .filter(
                            (rt) => rt.enabled || rt.runtime_id === (doc.shared?.runtime ?? "")
                          )
                          .map((rt) => (
                            <option
                              key={rt.runtime_id}
                              value={rt.runtime_id}
                              disabled={!rt.enabled}
                            >
                              {rt.display_name} ({rt.runtime_id})
                              {rt.enabled ? "" : " [已禁用]"}
                            </option>
                          ))}
                      </Select>
                    </Field>

                    <Field label="模型">
                      <Select
                        value={doc.shared?.model ?? ""}
                        disabled={!sharedRt && !doc.shared?.model}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.model = e.target.value || undefined;
                            d.shared.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {doc.shared?.model &&
                          !sharedModels.some((m) => m.id === doc.shared?.model) && (
                            <option value={doc.shared.model}>{doc.shared.model}</option>
                          )}
                        {sharedModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.display_name} ({m.id})
                          </option>
                        ))}
                      </Select>
                    </Field>

                    {sharedEfforts.length > 0 && (
                      <Field label="思考等级">
                        <Select
                          value={doc.shared?.reasoning_effort ?? ""}
                          onChange={(e) =>
                            updateDoc((d) => {
                              d.shared = d.shared ?? {};
                              d.shared.reasoning_effort = e.target.value || undefined;
                            })
                          }
                        >
                          <option value="">跟随默认</option>
                          {sharedEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {eff}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    )}

                    <Field label="Skills">
                      <div className="zf-picker-grid">
                        {sharedSkills.map((sk) => {
                          const checked = (doc.shared?.skills ?? []).includes(sk.id);
                          return (
                            <button
                              key={sk.id}
                              type="button"
                              className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                              onClick={() =>
                                updateDoc((d) => {
                                  d.shared = d.shared ?? {};
                                  d.shared.skills = toggleArrayItem(d.shared.skills, sk.id);
                                })
                              }
                            >
                              <span
                                style={{
                                  width: 14,
                                  height: 14,
                                  marginTop: 2,
                                  borderRadius: 4,
                                  border: "1px solid var(--zf-border-strong)",
                                  display: "inline-flex",
                                  alignItems: "center",
                                  justifyContent: "center",
                                  background: checked ? "var(--zf-accent)" : "transparent",
                                  color: "var(--zf-accent-fg)",
                                  flexShrink: 0,
                                }}
                              >
                                {checked && <Check size={10} />}
                              </span>
                              <span
                                style={{
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 1,
                                  minWidth: 0,
                                }}
                              >
                                <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                  {sk.name}
                                </strong>
                                <code
                                  className="zf-mono"
                                  style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}
                                >
                                  {sk.id}
                                </code>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </Field>

                    <Field label="MCP">
                      <div className="zf-picker-grid">
                        {sharedMcps.map((mcp) => {
                          const locked = mcp.id === "zeroflow-core";
                          const checked = locked || (doc.shared?.mcp ?? []).includes(mcp.id);
                          return (
                            <button
                              key={mcp.id}
                              type="button"
                              className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                              onClick={() => {
                                if (locked) return;
                                updateDoc((d) => {
                                  d.shared = d.shared ?? {};
                                  d.shared.mcp = toggleArrayItem(d.shared.mcp, mcp.id);
                                });
                              }}
                            >
                              <span
                                style={{
                                  width: 14,
                                  height: 14,
                                  marginTop: 2,
                                  borderRadius: 4,
                                  border: "1px solid var(--zf-border-strong)",
                                  display: "inline-flex",
                                  alignItems: "center",
                                  justifyContent: "center",
                                  background: checked ? "var(--zf-accent)" : "transparent",
                                  color: "var(--zf-accent-fg)",
                                  flexShrink: 0,
                                }}
                              >
                                {locked ? (
                                  <Lock size={9} />
                                ) : checked ? (
                                  <Check size={10} />
                                ) : null}
                              </span>
                              <span
                                style={{
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 1,
                                  minWidth: 0,
                                }}
                              >
                                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                                  <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                    {mcp.name}
                                  </strong>
                                  <Badge variant="neutral" mono>
                                    {mcp.transport}
                                  </Badge>
                                </span>
                                <code
                                  className="zf-mono"
                                  style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}
                                >
                                  {mcp.id}
                                </code>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </Field>

                    <Field label="CLI">
                      <Input
                        value={(doc.shared?.cli ?? []).join(", ")}
                        placeholder="逗号分隔"
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.cli = parseCommaCli(e.target.value);
                          })
                        }
                      />
                    </Field>
                  </div>
                </div>
              ) : (
                <EmptyState icon={<Layers size={18} />} title="YAML 语法错误" />
              )
            ) : (
              <Textarea
                className="zf-mono"
                style={{ flex: 1, minHeight: "100%", fontSize: 12 }}
                value={yamlText}
                onChange={(e) => {
                  setYamlText(e.target.value);
                }}
              />
            )}
          </PanelBody>
        </Panel>
      </div>

      <Modal
        open={newCanvasOpen}
        onClose={() => setNewCanvasOpen(false)}
        title="新建画布"
        footer={
          <>
            <Button variant="ghost" onClick={() => setNewCanvasOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={!newWfIdValid}
              onClick={handleCreateNewCanvas}
            >
              创建
            </Button>
          </>
        }
      >
        <Field label="名称">
          <Input
            autoFocus
            value={newWfName}
            placeholder="新建工作流"
            onChange={(e) => setNewWfName(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
            }}
          />
        </Field>
        <div className="zf-form-grid-2">
          <Field
            label="ID"
            hint={!newWfIdValid ? "小写字母开头，仅含小写字母/数字/-/_" : undefined}
          >
            <Input
              className="zf-mono"
              value={newWfId}
              placeholder="new-workflow"
              onChange={(e) => setNewWfId(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
              }}
            />
          </Field>
          <Field label="版本">
            <Input
              className="zf-mono"
              value={newWfVersion}
              placeholder="1.0.0"
              onChange={(e) => setNewWfVersion(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
              }}
            />
          </Field>
        </div>
        <Field label="初始画布">
          <SegmentedControl<"blank" | "single">
            fullWidth
            value={newWfPreset}
            onChange={setNewWfPreset}
            options={[
              { value: "blank", label: "空白（开始 → 结束）" },
              { value: "single", label: "单节点（开始 → 任务 → 结束）" },
            ]}
          />
        </Field>
      </Modal>
    </div>
  );
}

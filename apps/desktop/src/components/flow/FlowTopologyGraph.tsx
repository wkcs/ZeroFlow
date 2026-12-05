import { useEffect, useMemo, useRef } from "react";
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
import { useTheme } from "../../theme/ThemeProvider";
import type { NodeRecord, StepRecord } from "../../types";
import { FlowTopologyNode, type FlowTopologyNodeData, type LiveOutputTarget } from "./FlowTopologyNode";

const NODE_TYPES = {
  flowNode: FlowTopologyNode,
};

interface Props {
  nodes: NodeRecord[];
  steps: StepRecord[];
  selectedNodeKey: string | null;
  onSelectNode: (nodeKey: string) => void;
  onRunNode: (nodeKey: string) => void;
  onRunStep: (stepKey: string) => void;
  onExpandDynamic: (nodeKey: string) => void;
  onRework: (nodeKey: string) => void;
  onOpenLiveOutput: (target: LiveOutputTarget) => void;
}

const NODE_W = 228;
const H_GAP = 42;
const V_GAP = 54;

function estimateNodeHeight(node: NodeRecord, stepCount: number): number {
  let h = 68;
  if (stepCount > 0) h += stepCount * 36 + 12;
  if (node.status === "running") h += 20;
  if (
    (node.mode === "dynamic_dag" && node.status === "ready") ||
    (node.mode !== "dynamic_dag" && (node.status === "ready" || node.status === "reworking")) ||
    node.status === "completed"
  ) {
    h += 32;
  }
  return h;
}

function getEdgeClass(sourceStatus?: string, targetStatus?: string, isDynamic?: boolean): string {
  if (sourceStatus === "running" || targetStatus === "running") return "zf-edge-active";
  if (isDynamic) return "zf-edge-dynamic";
  if (sourceStatus === "completed" && targetStatus === "completed") return "zf-edge-done";
  if (sourceStatus === "completed" && (targetStatus === "ready" || targetStatus === "reworking")) {
    return "zf-edge-active";
  }
  return "zf-edge-idle";
}

function getMarkerColor(edgeClass: string): string {
  switch (edgeClass) {
    case "zf-edge-active":
      return "var(--zf-info)";
    case "zf-edge-dynamic":
      return "var(--zf-dynamic)";
    case "zf-edge-done":
      return "var(--zf-ok)";
    default:
      return "var(--zf-border-strong)";
  }
}

function buildGraph(
  nodeRecords: NodeRecord[],
  stepRecords: StepRecord[],
  selectedNodeKey: string | null,
  callbacks: {
    onRunNode: (nodeKey: string) => void;
    onRunStep: (stepKey: string) => void;
    onExpandDynamic: (nodeKey: string) => void;
    onRework: (nodeKey: string) => void;
    onOpenLiveOutput: (target: LiveOutputTarget) => void;
  }
): { rfNodes: Node<FlowTopologyNodeData>[]; rfEdges: Edge[] } {
  const stepsByNode = new Map<string, StepRecord[]>();
  for (const s of stepRecords) {
    const arr = stepsByNode.get(s.node_key) ?? [];
    arr.push(s);
    stepsByNode.set(s.node_key, arr);
  }

  const byKey = new Map(nodeRecords.map((n) => [n.node_key, n]));
  const topNodes = nodeRecords.filter((n) => !n.parent_node_key);
  const childrenByParent = new Map<string, NodeRecord[]>();
  for (const n of nodeRecords) {
    if (n.parent_node_key) {
      const arr = childrenByParent.get(n.parent_node_key) ?? [];
      arr.push(n);
      childrenByParent.set(n.parent_node_key, arr);
    }
  }

  // Compute topological depth for a group of nodes
  const computeLayers = (group: NodeRecord[]): Map<string, number> => {
    const groupKeys = new Set(group.map((n) => n.node_key));
    const groupByKey = new Map(group.map((n) => [n.node_key, n]));
    const depth = new Map<string, number>();
    const calc = (key: string, visiting = new Set<string>()): number => {
      if (depth.has(key)) return depth.get(key)!;
      if (visiting.has(key)) return 0;
      visiting.add(key);
      const spec = groupByKey.get(key);
      const deps = (spec?.depends_on ?? []).filter((d) => groupKeys.has(d));
      const d = deps.length === 0 ? 0 : Math.max(...deps.map((p) => calc(p, visiting) + 1));
      visiting.delete(key);
      depth.set(key, d);
      return d;
    };
    for (const n of group) calc(n.node_key);
    return depth;
  };

  const topLayers = computeLayers(topNodes);
  const maxTopLayer = Math.max(0, ...Array.from(topLayers.values()));
  const positions = new Map<string, { x: number; y: number }>();

  let currentY = 24;
  for (let layer = 0; layer <= maxTopLayer; layer++) {
    const layerNodes = topNodes.filter((n) => (topLayers.get(n.node_key) ?? 0) === layer);
    if (layerNodes.length === 0) continue;

    // Calculate sub-blocks width so multi-branch layers never collide
    const blocks = layerNodes.map((n) => {
      const children = childrenByParent.get(n.node_key) ?? [];
      if (children.length === 0) {
        return { node: n, children, width: NODE_W, childLayers: new Map<string, number>() };
      }
      const childLayers = computeLayers(children);
      const maxChildLayer = Math.max(0, ...Array.from(childLayers.values()));
      let maxInRow = 1;
      for (let cl = 0; cl <= maxChildLayer; cl++) {
        const count = children.filter((c) => (childLayers.get(c.node_key) ?? 0) === cl).length;
        if (count > maxInRow) maxInRow = count;
      }
      const blockW = Math.max(NODE_W, maxInRow * NODE_W + (maxInRow - 1) * H_GAP);
      return { node: n, children, width: blockW, childLayers };
    });

    const totalRowW =
      blocks.reduce((acc, b) => acc + b.width, 0) + Math.max(0, blocks.length - 1) * H_GAP;
    let cursorX = -totalRowW / 2;
    let maxBlockBottomY = currentY;

    for (const blk of blocks) {
      const centerX = cursorX + blk.width / 2;
      positions.set(blk.node.node_key, { x: centerX - NODE_W / 2, y: currentY });

      let blockBottom =
        currentY + estimateNodeHeight(blk.node, (stepsByNode.get(blk.node.node_key) ?? []).length);

      if (blk.children.length > 0) {
        let childY = blockBottom + V_GAP;
        const maxCL = Math.max(0, ...Array.from(blk.childLayers.values()));
        for (let cl = 0; cl <= maxCL; cl++) {
          const rowChildren = blk.children.filter(
            (c) => (blk.childLayers.get(c.node_key) ?? 0) === cl
          );
          const rowW =
            rowChildren.length * NODE_W + Math.max(0, rowChildren.length - 1) * H_GAP;
          let cx = centerX - rowW / 2;
          let rowMaxH = 0;
          for (const child of rowChildren) {
            positions.set(child.node_key, { x: cx, y: childY });
            const ch = estimateNodeHeight(
              child,
              (stepsByNode.get(child.node_key) ?? []).length
            );
            if (ch > rowMaxH) rowMaxH = ch;
            cx += NODE_W + H_GAP;
          }
          childY += rowMaxH + V_GAP;
        }
        blockBottom = childY - V_GAP;
      }

      if (blockBottom > maxBlockBottomY) maxBlockBottomY = blockBottom;
      cursorX += blk.width + H_GAP;
    }

    currentY = maxBlockBottomY + V_GAP;
  }

  const rfNodes: Node<FlowTopologyNodeData>[] = nodeRecords.map((n) => ({
    id: n.node_key,
    type: "flowNode",
    position: positions.get(n.node_key) ?? { x: 0, y: 0 },
    draggable: false,
    selectable: true,
    data: {
      node: n,
      steps: stepsByNode.get(n.node_key) ?? [],
      selected: selectedNodeKey === n.node_key,
      childCount: (childrenByParent.get(n.node_key) ?? []).length,
      onRunNode: callbacks.onRunNode,
      onRunStep: callbacks.onRunStep,
      onExpandDynamic: callbacks.onExpandDynamic,
      onRework: callbacks.onRework,
      onOpenLiveOutput: callbacks.onOpenLiveOutput,
    },
  }));

  const rfEdges: Edge[] = [];
  const pushEdge = (
    source: string,
    target: string,
    isDynamic: boolean
  ) => {
    const srcNode = byKey.get(source);
    const tgtNode = byKey.get(target);
    const cls = getEdgeClass(srcNode?.status, tgtNode?.status, isDynamic);
    const color = getMarkerColor(cls);
    rfEdges.push({
      id: `${source}->${target}`,
      source,
      target,
      type: "smoothstep",
      className: cls,
      markerEnd: {
        type: MarkerType.ArrowClosed,
        width: 15,
        height: 15,
        color,
      },
    });
  };

  // Connect dynamic_dag container -> entry children (children with no in-container deps)
  for (const [parentKey, children] of childrenByParent.entries()) {
    const childKeySet = new Set(children.map((c) => c.node_key));
    for (const child of children) {
      const innerDeps = child.depends_on.filter((d) => childKeySet.has(d));
      if (innerDeps.length === 0) {
        pushEdge(parentKey, child.node_key, true);
      } else {
        for (const dep of innerDeps) {
          pushEdge(dep, child.node_key, true);
        }
      }
    }
  }

  // Connect top-level dependencies (routing from expanded dynamic_dag leaf children when present)
  for (const n of topNodes) {
    for (const dep of n.depends_on) {
      const depChildren = childrenByParent.get(dep) ?? [];
      if (depChildren.length > 0) {
        const depChildKeys = new Set(depChildren.map((c) => c.node_key));
        const hasDependantInGroup = new Set<string>();
        for (const c of depChildren) {
          for (const cd of c.depends_on) {
            if (depChildKeys.has(cd)) hasDependantInGroup.add(cd);
          }
        }
        const leaves = depChildren.filter((c) => !hasDependantInGroup.has(c.node_key));
        for (const leaf of leaves) {
          pushEdge(leaf.node_key, n.node_key, true);
        }
      } else {
        pushEdge(dep, n.node_key, false);
      }
    }
  }

  return { rfNodes, rfEdges };
}

export function FlowTopologyGraph({
  nodes,
  steps,
  selectedNodeKey,
  onSelectNode,
  onRunNode,
  onRunStep,
  onExpandDynamic,
  onRework,
  onOpenLiveOutput,
}: Props) {
  const { resolvedMode } = useTheme();
  const instanceRef = useRef<ReactFlowInstance<Node<FlowTopologyNodeData>, Edge> | null>(null);

  const { rfNodes, rfEdges } = useMemo(
    () =>
      buildGraph(nodes, steps, selectedNodeKey, {
        onRunNode,
        onRunStep,
        onExpandDynamic,
        onRework,
        onOpenLiveOutput,
      }),
    [nodes, steps, selectedNodeKey, onRunNode, onRunStep, onExpandDynamic, onRework, onOpenLiveOutput]
  );

  // Re-fit smoothly whenever topology structure changes (e.g. dynamic_dag expansion)
  const topologySig = useMemo(
    () => `${nodes.map((n) => n.node_key).join(",")}|${edgesSig(rfEdges)}`,
    [nodes, rfEdges]
  );

  useEffect(() => {
    const inst = instanceRef.current;
    if (!inst) return;
    const raf = window.requestAnimationFrame(() => {
      void inst.fitView({ padding: 0.16, duration: 260 });
    });
    return () => window.cancelAnimationFrame(raf);
  }, [topologySig]);

  return (
    <div className="zf-topo-canvas">
      <ReactFlow
        colorMode={resolvedMode}
        nodes={rfNodes}
        edges={rfEdges}
        nodeTypes={NODE_TYPES}
        nodesDraggable={false}
        nodesConnectable={false}
        elementsSelectable
        onNodeClick={(_, n) => {
          onSelectNode(n.id);
          if (n.data.node.status === "running") {
            onOpenLiveOutput({
              kind: "node",
              nodeKey: n.data.node.node_key,
              title: n.data.node.title,
            });
          }
        }}
        onInit={(inst) => {
          instanceRef.current = inst;
          window.requestAnimationFrame(() => {
            void inst.fitView({ padding: 0.16 });
          });
        }}
        fitView
        fitViewOptions={{ padding: 0.16 }}
        minZoom={0.25}
        maxZoom={1.5}
      >
        <Background
          variant={BackgroundVariant.Dots}
          gap={16}
          size={1}
          color="var(--zf-border-subtle)"
        />
        <Controls showInteractive={false} />
      </ReactFlow>
    </div>
  );
}

function edgesSig(edges: Edge[]): string {
  return edges.map((e) => e.id).join(",");
}

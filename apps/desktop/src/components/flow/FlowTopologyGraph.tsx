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
import { useTheme } from "../../theme/ThemeProvider";
import type { EdgeRecord, NodeRecord } from "../../types";
import { FlowTopologyNode, type FlowTopologyNodeData } from "./FlowTopologyNode";

const NODE_TYPES = {
  flowNode: FlowTopologyNode,
};

interface Props {
  nodes: NodeRecord[];
  edges: EdgeRecord[];
  selectedNodeKey: string | null;
  onSelectNode: (nodeKey: string) => void;
}

const NODE_W = 228;
const CONTROL_H = 44;
const NODE_H = 104;
const H_GAP = 42;
const V_GAP = 46;

function isActiveStatus(status: string): boolean {
  return status === "running" || status === "reworking" || status === "waiting_approval";
}

function estimateSelfHeight(node: NodeRecord, isContainer: boolean): number {
  if (node.kind === "start" || node.kind === "end") return CONTROL_H;
  let h = NODE_H;
  if (isContainer) h += 26;
  if (node.last_summary && !isContainer) h += 24;
  return h;
}

function resolveEdgeClass(
  edge: EdgeRecord,
  src?: NodeRecord,
  tgt?: NodeRecord
): { cls: string; markerColor: string } {
  const active =
    edge.active || src?.status === "running" || tgt?.status === "running";
  if (edge.source_output === "error") {
    return {
      cls: active ? "zf-edge-error is-active" : "zf-edge-error",
      markerColor: "var(--zf-err)",
    };
  }
  if (edge.source_output === "end") {
    return {
      cls: "zf-edge-end",
      markerColor: "var(--zf-ok)",
    };
  }
  if (edge.source_output === "branch") {
    return {
      cls: "zf-edge-branch",
      markerColor: "var(--zf-warn)",
    };
  }
  if (active) {
    return { cls: "zf-edge-active", markerColor: "var(--zf-info)" };
  }
  if (src?.is_dynamic || tgt?.is_dynamic) {
    return { cls: "zf-edge-dynamic", markerColor: "var(--zf-dynamic)" };
  }
  if (src?.status === "completed" && tgt?.status === "completed") {
    return { cls: "zf-edge-done", markerColor: "var(--zf-ok)" };
  }
  return { cls: "zf-edge-idle", markerColor: "var(--zf-border-strong)" };
}

function buildGraph(
  nodeRecords: NodeRecord[],
  edgeRecords: EdgeRecord[],
  selectedNodeKey: string | null,
  expandedMap: Record<string, boolean>,
  onToggleExpand: (nodeKey: string) => void
): { rfNodes: Node<FlowTopologyNodeData>[]; rfEdges: Edge[] } {
  const byKey = new Map(nodeRecords.map((n) => [n.node_key, n]));
  const childrenByParent = new Map<string, NodeRecord[]>();
  for (const n of nodeRecords) {
    if (n.parent_node_key) {
      const arr = childrenByParent.get(n.parent_node_key) ?? [];
      arr.push(n);
      childrenByParent.set(n.parent_node_key, arr);
    }
  }

  interface ScopeBox {
    width: number;
    height: number;
    layers: NodeRecord[][];
    subBoxes: Map<string, ScopeBox>;
  }

  const measureScope = (scopeKey: string | null): ScopeBox => {
    const scopeNodes = nodeRecords.filter(
      (n) => (n.parent_node_key ?? null) === scopeKey
    );
    const scopeKeys = new Set(scopeNodes.map((n) => n.node_key));
    const scopeEdges = edgeRecords.filter(
      (e) =>
        (e.scope_node_key ?? null) === scopeKey &&
        scopeKeys.has(e.source_key) &&
        scopeKeys.has(e.target_key)
    );

    const depth = new Map<string, number>();
    const outgoing = new Map<string, string[]>();
    for (const e of scopeEdges) {
      const arr = outgoing.get(e.source_key) ?? [];
      arr.push(e.target_key);
      outgoing.set(e.source_key, arr);
    }

    const roots = scopeNodes.filter(
      (n) =>
        n.kind === "start" ||
        (n.depends_on.filter((d) => scopeKeys.has(d)).length === 0 &&
          !scopeEdges.some((e) => e.target_key === n.node_key))
    );
    for (const r of roots) {
      const q: Array<{ key: string; d: number }> = [{ key: r.node_key, d: 0 }];
      while (q.length > 0) {
        const cur = q.shift()!;
        if ((depth.get(cur.key) ?? -1) >= cur.d) continue;
        if (cur.d > scopeNodes.length + 2) continue;
        depth.set(cur.key, cur.d);
        for (const nxt of outgoing.get(cur.key) ?? []) {
          q.push({ key: nxt, d: cur.d + 1 });
        }
      }
    }
    // Fallback for depends_on without explicit EdgeRecord
    for (const n of scopeNodes) {
      if (!depth.has(n.node_key)) {
        const d =
          n.kind === "end"
            ? scopeNodes.length
            : Math.max(0, ...n.depends_on.map((dk) => (depth.get(dk) ?? 0) + 1));
        depth.set(n.node_key, d);
      }
    }

    const layerMap = new Map<number, NodeRecord[]>();
    for (const n of scopeNodes) {
      const d = depth.get(n.node_key) ?? 0;
      const arr = layerMap.get(d) ?? [];
      arr.push(n);
      layerMap.set(d, arr);
    }
    const sortedDepths = Array.from(layerMap.keys()).sort((a, b) => a - b);
    const layers = sortedDepths.map((d) => layerMap.get(d)!);

    const subBoxes = new Map<string, ScopeBox>();
    let totalHeight = 0;
    let maxWidth = NODE_W;

    layers.forEach((layer, lIdx) => {
      let layerWidth = 0;
      let layerHeight = 0;
      layer.forEach((n, idx) => {
        const kids = childrenByParent.get(n.node_key) ?? [];
        const isContainer = n.kind === "workflow" || (n.is_dynamic && kids.length > 0);
        const expanded = isContainer && Boolean(expandedMap[n.node_key]) && kids.length > 0;
        let boxW = NODE_W;
        let boxH = estimateSelfHeight(n, isContainer);
        if (expanded) {
          const sub = measureScope(n.node_key);
          subBoxes.set(n.node_key, sub);
          boxW = Math.max(NODE_W, sub.width + 24);
          boxH = boxH + V_GAP + sub.height;
        }
        layerWidth += boxW + (idx > 0 ? H_GAP : 0);
        layerHeight = Math.max(layerHeight, boxH);
      });
      maxWidth = Math.max(maxWidth, layerWidth);
      totalHeight += layerHeight + (lIdx > 0 ? V_GAP : 0);
    });

    return { width: maxWidth, height: totalHeight, layers, subBoxes };
  };

  const rfNodes: Node<FlowTopologyNodeData>[] = [];
  const rfEdges: Edge[] = [];
  const visibleKeys = new Set<string>();

  const placeScope = (_scopeKey: string | null, box: ScopeBox, originX: number, originY: number) => {
    let curY = originY;
    for (const layer of box.layers) {
      const itemWidths = layer.map((n) => {
        const sub = box.subBoxes.get(n.node_key);
        return sub ? Math.max(NODE_W, sub.width + 24) : NODE_W;
      });
      const layerTotalW =
        itemWidths.reduce((sum, w) => sum + w, 0) + Math.max(0, layer.length - 1) * H_GAP;
      let curX = originX + (box.width - layerTotalW) / 2;
      let layerMaxH = 0;

      layer.forEach((n, idx) => {
        const slotW = itemWidths[idx];
        const kids = childrenByParent.get(n.node_key) ?? [];
        const isContainer = n.kind === "workflow" || (n.is_dynamic && kids.length > 0);
        const isExpanded = isContainer && Boolean(expandedMap[n.node_key]) && kids.length > 0;
        const doneChildCount = kids.filter((c) => c.status === "completed").length;
        const selfH = estimateSelfHeight(n, isContainer);

        const nodeX = curX + (slotW - NODE_W) / 2;
        visibleKeys.add(n.node_key);
        rfNodes.push({
          id: n.node_key,
          type: "flowNode",
          position: { x: nodeX, y: curY },
          data: {
            node: n,
            selected: selectedNodeKey === n.node_key,
            isContainer,
            isExpanded,
            childCount: kids.length,
            doneChildCount,
            onToggleExpand,
          },
        });

        const sub = box.subBoxes.get(n.node_key);
        let slotH = selfH;
        if (sub) {
          const subOriginX = curX + (slotW - sub.width) / 2;
          const subOriginY = curY + selfH + V_GAP;
          placeScope(n.node_key, sub, subOriginX, subOriginY);
          slotH = selfH + V_GAP + sub.height;

          const subStart = kids.find((k) => k.kind === "start") ?? kids[0];
          if (subStart) {
            rfEdges.push({
              id: `enter:${n.node_key}->${subStart.node_key}`,
              source: n.node_key,
              sourceHandle: "next",
              target: subStart.node_key,
              targetHandle: "in",
              type: "smoothstep",
              className: isActiveStatus(n.status) ? "zf-edge-active" : "zf-edge-dynamic",
              markerEnd: {
                type: MarkerType.ArrowClosed,
                color: isActiveStatus(n.status) ? "var(--zf-info)" : "var(--zf-dynamic)",
                width: 16,
                height: 16,
              },
            });
          }
        }

        layerMaxH = Math.max(layerMaxH, slotH);
        curX += slotW + H_GAP;
      });

      curY += layerMaxH + V_GAP;
    }
  };

  const rootBox = measureScope(null);
  placeScope(null, rootBox, 40, 24);

  for (const e of edgeRecords) {
    if (!visibleKeys.has(e.source_key) || !visibleKeys.has(e.target_key)) continue;
    const src = byKey.get(e.source_key);
    const tgt = byKey.get(e.target_key);
    const { cls, markerColor } = resolveEdgeClass(e, src, tgt);
    const outPort = src?.outputs?.find((p) => p.id === e.source_output);
    const edgeLabel =
      e.label ||
      (e.source_output && e.source_output !== "next"
        ? outPort?.label || e.source_output
        : undefined);

    rfEdges.push({
      id: e.edge_id,
      source: e.source_key,
      sourceHandle: e.source_output || "next",
      target: e.target_key,
      targetHandle: "in",
      type: "smoothstep",
      className: cls,
      label: edgeLabel,
      markerEnd: {
        type: MarkerType.ArrowClosed,
        color: markerColor,
        width: 17,
        height: 17,
      },
    });
  }

  return { rfNodes, rfEdges };
}

export function FlowTopologyGraph({
  nodes,
  edges,
  selectedNodeKey,
  onSelectNode,
}: Props) {
  const { resolvedMode } = useTheme();
  const rfRef = useRef<ReactFlowInstance<Node<FlowTopologyNodeData>, Edge> | null>(null);
  const [expandedMap, setExpandedMap] = useState<Record<string, boolean>>({});
  const prevActiveRef = useRef<Record<string, boolean>>({});

  // Auto-expand container workflow / dynamic nodes upon entering active state, and collapse upon exiting
  useEffect(() => {
    const childrenByParent = new Map<string, NodeRecord[]>();
    for (const n of nodes) {
      if (n.parent_node_key) {
        const arr = childrenByParent.get(n.parent_node_key) ?? [];
        arr.push(n);
        childrenByParent.set(n.parent_node_key, arr);
      }
    }

    const hasActiveDescendant = (key: string): boolean => {
      const kids = childrenByParent.get(key) ?? [];
      for (const k of kids) {
        if (isActiveStatus(k.status) || hasActiveDescendant(k.node_key)) {
          return true;
        }
      }
      return false;
    };

    const containers = nodes.filter(
      (n) =>
        n.kind === "workflow" ||
        (n.is_dynamic && (childrenByParent.get(n.node_key)?.length ?? 0) > 0)
    );
    if (containers.length === 0) return;

    setExpandedMap((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const c of containers) {
        const nowActive = isActiveStatus(c.status) || hasActiveDescendant(c.node_key);
        const wasActive = prevActiveRef.current[c.node_key];
        if (wasActive === undefined) {
          if (nowActive && !next[c.node_key]) {
            next[c.node_key] = true;
            changed = true;
          }
        } else if (!wasActive && nowActive) {
          if (!next[c.node_key]) {
            next[c.node_key] = true;
            changed = true;
          }
        } else if (wasActive && !nowActive) {
          if (next[c.node_key]) {
            next[c.node_key] = false;
            changed = true;
          }
        }
        prevActiveRef.current[c.node_key] = nowActive;
      }
      return changed ? next : prev;
    });
  }, [nodes]);

  const handleToggleExpand = useCallback((nodeKey: string) => {
    setExpandedMap((prev) => ({
      ...prev,
      [nodeKey]: !prev[nodeKey],
    }));
  }, []);

  const { rfNodes, rfEdges } = useMemo(
    () => buildGraph(nodes, edges, selectedNodeKey, expandedMap, handleToggleExpand),
    [nodes, edges, selectedNodeKey, expandedMap, handleToggleExpand]
  );

  useEffect(() => {
    if (!rfRef.current) return;
    const t = window.setTimeout(() => {
      void rfRef.current?.fitView({ padding: 0.16, duration: 240 });
    }, 50);
    return () => window.clearTimeout(t);
  }, [rfNodes.length, rfEdges.length]);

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
        onNodeClick={(_, n) => onSelectNode(n.id)}
        onInit={(inst) => {
          rfRef.current = inst;
          window.requestAnimationFrame(() => {
            void inst.fitView({ padding: 0.16 });
          });
        }}
        fitView
        fitViewOptions={{ padding: 0.16 }}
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
  );
}

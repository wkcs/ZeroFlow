import type { NodeKind, OutputPortSpec } from "../../types";

export interface LayoutNodeInput {
  id: string;
  order: number;
  kind: NodeKind;
  outputs: OutputPortSpec[];
  dynamic?: boolean;
}

export interface LayoutEdgeInput {
  id: string;
  source: string;
  source_output?: string;
  target: string;
}

export interface NodeDimensions {
  width: number;
  height: number;
}

export interface LayoutOptions {
  measuredSizes?: Record<string, NodeDimensions>;
  centerX?: number;
  topY?: number;
  hGap?: number;
  vGap?: number;
  cardWidth?: number;
  cardHeight?: number;
  controlSize?: NodeDimensions;
}

/** 节点卡片最大宽度上限，避免多端口时卡片无限横向膨胀。 */
export const CARD_MAX_WIDTH = 420;
const DEFAULT_CONTROL_SIZE: NodeDimensions = { width: 88, height: 34 };
const DEFAULT_CARD_WIDTH = 228;
const DEFAULT_CARD_HEIGHT = 122;

export function computeNodeCardWidth(
  portCount: number,
  baseWidth = DEFAULT_CARD_WIDTH,
  direction: "TB" | "LR" = "TB"
): number {
  if (direction === "LR") {
    return Math.min(CARD_MAX_WIDTH, Math.max(baseWidth, 240));
  }
  return Math.min(
    CARD_MAX_WIDTH,
    Math.max(baseWidth, Math.max(1, portCount) * 92 + 20)
  );
}

export function estimateStudioNodeSize(
  node: LayoutNodeInput,
  options?: Pick<LayoutOptions, "cardWidth" | "cardHeight" | "controlSize"> & {
    direction?: "TB" | "LR";
  }
): NodeDimensions {
  if (node.kind === "start" || node.kind === "end") {
    return options?.controlSize ?? DEFAULT_CONTROL_SIZE;
  }
  const direction = options?.direction ?? "TB";
  const baseWidth = options?.cardWidth ?? DEFAULT_CARD_WIDTH;
  const baseHeight = options?.cardHeight ?? DEFAULT_CARD_HEIGHT;
  const width = computeNodeCardWidth(node.outputs.length, baseWidth, direction);
  // LR 模式下输出端口位于右侧竖排，按端口数动态预留高度避免重叠
  const height =
    direction === "LR"
      ? Math.max(baseHeight, Math.max(1, node.outputs.length) * 30 + 36)
      : Math.max(baseHeight, 134);
  return { width, height };
}

function isErrorEdge(
  edge: LayoutEdgeInput,
  nodeMap: Map<string, LayoutNodeInput>
): boolean {
  const src = nodeMap.get(edge.source);
  const port = src?.outputs.find((p) => p.id === (edge.source_output || "next"));
  return port?.kind === "error" || edge.source_output === "error";
}

function canReach(
  start: string,
  goal: string,
  adj: Map<string, Set<string>>
): boolean {
  if (start === goal) return true;
  const visited = new Set<string>([start]);
  const queue: string[] = [start];
  while (queue.length > 0) {
    const cur = queue.shift()!;
    const neighbors = adj.get(cur);
    if (!neighbors) continue;
    for (const nxt of neighbors) {
      if (nxt === goal) return true;
      if (!visited.has(nxt)) {
        visited.add(nxt);
        queue.push(nxt);
      }
    }
  }
  return false;
}

/**
 * Hierarchical Sugiyama-style DAG layout for Studio canvas:
 * - Breaks rework / cycle back-edges before layering so loops never explode depth
 * - Longest-path topological layering from start, pinning end to bottom layer
 * - Barycenter ordering (port-aware) to minimize edge crossings
 * - Centers every layer around a common vertical axis using real/estimated node sizes
 * - Arranges disconnected components neatly to the right without overlap
 */
export function computeStudioLayout(
  nodes: LayoutNodeInput[],
  edges: LayoutEdgeInput[],
  options: LayoutOptions = {}
): Record<string, { x: number; y: number }> {
  if (nodes.length === 0) return {};

  const centerX = options.centerX ?? 360;
  const topY = options.topY ?? 40;
  const hGap = options.hGap ?? 64;
  const vGap = options.vGap ?? 64;

  const cardWidth = options.cardWidth ?? DEFAULT_CARD_WIDTH;
  const cardHeight = options.cardHeight ?? DEFAULT_CARD_HEIGHT;
  const controlSize = options.controlSize ?? DEFAULT_CONTROL_SIZE;

  const nodeMap = new Map(nodes.map((n) => [n.id, n]));
  const sizeOf = (id: string): NodeDimensions => {
    const measured = options.measuredSizes?.[id];
    if (measured && measured.width > 10 && measured.height > 10) {
      return measured;
    }
    const n = nodeMap.get(id);
    return n
      ? estimateStudioNodeSize(n, { cardWidth, cardHeight, controlSize })
      : { width: cardWidth, height: cardHeight };
  };

  const validEdges = edges.filter(
    (e) => e.source !== e.target && nodeMap.has(e.source) && nodeMap.has(e.target)
  );

  // Separate non-error edges (primary spine) from error edges (potential rework loops)
  const primaryEdges: LayoutEdgeInput[] = [];
  const errorEdges: LayoutEdgeInput[] = [];
  for (const e of validEdges) {
    if (isErrorEdge(e, nodeMap)) {
      errorEdges.push(e);
    } else {
      primaryEdges.push(e);
    }
  }

  // Build acyclic forward DAG: first add primary edges without creating cycles
  const forwardAdj = new Map<string, Set<string>>();
  const forwardEdges: LayoutEdgeInput[] = [];
  const addAcyclicEdge = (e: LayoutEdgeInput) => {
    if (canReach(e.target, e.source, forwardAdj)) {
      return false;
    }
    let set = forwardAdj.get(e.source);
    if (!set) {
      set = new Set<string>();
      forwardAdj.set(e.source, set);
    }
    if (!set.has(e.target)) {
      set.add(e.target);
    }
    forwardEdges.push(e);
    return true;
  };

  // Sort primary edges deterministically (start first, then by source order)
  const sortedPrimary = [...primaryEdges].sort((a, b) => {
    const na = nodeMap.get(a.source)!;
    const nb = nodeMap.get(b.source)!;
    const pa = na.kind === "start" ? -1 : na.order;
    const pb = nb.kind === "start" ? -1 : nb.order;
    return pa - pb;
  });
  for (const e of sortedPrimary) {
    addAcyclicEdge(e);
  }
  // Error edges only participate in forward layering if they point to a non-ancestor (e.g., error handler node)
  for (const e of errorEdges) {
    addAcyclicEdge(e);
  }

  const startNode = nodes.find((n) => n.kind === "start");
  const endNode = nodes.find((n) => n.kind === "end");

  // Determine main component reachable from start (plus end)
  const reachableFromStart = new Set<string>();
  if (startNode) {
    const q: string[] = [startNode.id];
    reachableFromStart.add(startNode.id);
    while (q.length > 0) {
      const cur = q.shift()!;
      for (const nxt of forwardAdj.get(cur) ?? []) {
        if (!reachableFromStart.has(nxt)) {
          reachableFromStart.add(nxt);
          q.push(nxt);
        }
      }
    }
  }
  if (endNode) {
    reachableFromStart.add(endNode.id);
  }

  const mainNodes = startNode
    ? nodes.filter((n) => reachableFromStart.has(n.id))
    : nodes;
  const floatingNodes = startNode
    ? nodes.filter((n) => !reachableFromStart.has(n.id))
    : [];

  const layoutSubgraph = (
    subNodes: LayoutNodeInput[],
    pinStartId?: string,
    pinEndId?: string
  ): { layers: LayoutNodeInput[][]; maxLayerWidth: number } => {
    if (subNodes.length === 0) return { layers: [], maxLayerWidth: 0 };
    const subSet = new Set(subNodes.map((n) => n.id));
    const subEdges = forwardEdges.filter(
      (e) => subSet.has(e.source) && subSet.has(e.target)
    );

    const incoming = new Map<string, LayoutEdgeInput[]>();
    const outgoing = new Map<string, LayoutEdgeInput[]>();
    const indeg = new Map<string, number>();
    for (const n of subNodes) {
      incoming.set(n.id, []);
      outgoing.set(n.id, []);
      indeg.set(n.id, 0);
    }
    for (const e of subEdges) {
      incoming.get(e.target)!.push(e);
      outgoing.get(e.source)!.push(e);
      indeg.set(e.target, (indeg.get(e.target) ?? 0) + 1);
    }

    // Kahn's topological sort + longest-path layer assignment
    const queue: string[] = [];
    const layerOf = new Map<string, number>();
    for (const n of subNodes) {
      if ((indeg.get(n.id) ?? 0) === 0) {
        queue.push(n.id);
        layerOf.set(n.id, 0);
      }
    }
    if (pinStartId && subSet.has(pinStartId)) {
      layerOf.set(pinStartId, 0);
    }

    while (queue.length > 0) {
      const u = queue.shift()!;
      const uLayer = layerOf.get(u) ?? 0;
      for (const e of outgoing.get(u) ?? []) {
        const nextL = Math.max(layerOf.get(e.target) ?? 0, uLayer + 1);
        layerOf.set(e.target, nextL);
        const rem = (indeg.get(e.target) ?? 1) - 1;
        indeg.set(e.target, rem);
        if (rem === 0) {
          queue.push(e.target);
        }
      }
    }

    for (const n of subNodes) {
      if (!layerOf.has(n.id)) {
        layerOf.set(n.id, 1);
      }
    }

    if (pinEndId && subSet.has(pinEndId)) {
      let maxNonEnd = 0;
      for (const n of subNodes) {
        if (n.id === pinEndId) continue;
        maxNonEnd = Math.max(maxNonEnd, layerOf.get(n.id) ?? 0);
      }
      layerOf.set(pinEndId, maxNonEnd + 1);
    }

    const layerMap = new Map<number, LayoutNodeInput[]>();
    for (const n of subNodes) {
      const l = layerOf.get(n.id) ?? 0;
      const arr = layerMap.get(l) ?? [];
      arr.push(n);
      layerMap.set(l, arr);
    }

    const sortedKeys = Array.from(layerMap.keys()).sort((a, b) => a - b);
    const layers = sortedKeys.map((k) =>
      layerMap.get(k)!.sort((a, b) => a.order - b.order || a.id.localeCompare(b.id))
    );

    // Port-aware barycenter crossing minimization (2 forward + 2 backward sweeps)
    const getPosIndex = (): Map<string, number> => {
      const idx = new Map<string, number>();
      for (const layer of layers) {
        layer.forEach((n, i) => idx.set(n.id, i));
      }
      return idx;
    };

    const portOffset = (edge: LayoutEdgeInput): number => {
      const src = nodeMap.get(edge.source);
      if (!src || src.outputs.length <= 1) return 0;
      const pIdx = src.outputs.findIndex((p) => p.id === (edge.source_output || "next"));
      if (pIdx < 0) return 0;
      return ((pIdx + 0.5) / src.outputs.length - 0.5) * 0.45;
    };

    for (let pass = 0; pass < 3; pass++) {
      // Top-down sweep
      const topPos = getPosIndex();
      for (let li = 1; li < layers.length; li++) {
        const layer = layers[li];
        if (layer.length <= 1) continue;
        const scores = new Map<string, number>();
        layer.forEach((n, i) => {
          const inc = incoming.get(n.id) ?? [];
          if (inc.length === 0) {
            scores.set(n.id, i);
          } else {
            const sum = inc.reduce(
              (acc, e) => acc + (topPos.get(e.source) ?? 0) + portOffset(e),
              0
            );
            scores.set(n.id, sum / inc.length);
          }
        });
        layer.sort((a, b) => {
          const diff = (scores.get(a.id) ?? 0) - (scores.get(b.id) ?? 0);
          return Math.abs(diff) > 1e-4 ? diff : a.order - b.order;
        });
      }

      // Bottom-up sweep
      const botPos = getPosIndex();
      for (let li = layers.length - 2; li >= 0; li--) {
        const layer = layers[li];
        if (layer.length <= 1) continue;
        const scores = new Map<string, number>();
        layer.forEach((n, i) => {
          const out = outgoing.get(n.id) ?? [];
          if (out.length === 0) {
            scores.set(n.id, i);
          } else {
            const sum = out.reduce(
              (acc, e) => acc + (botPos.get(e.target) ?? 0) - portOffset(e),
              0
            );
            scores.set(n.id, sum / out.length);
          }
        });
        layer.sort((a, b) => {
          const diff = (scores.get(a.id) ?? 0) - (scores.get(b.id) ?? 0);
          return Math.abs(diff) > 1e-4 ? diff : a.order - b.order;
        });
      }
    }

    let maxLayerWidth = 0;
    for (const layer of layers) {
      const w =
        layer.reduce((sum, n) => sum + sizeOf(n.id).width, 0) +
        Math.max(0, layer.length - 1) * hGap;
      maxLayerWidth = Math.max(maxLayerWidth, w);
    }

    return { layers, maxLayerWidth };
  };

  const positions: Record<string, { x: number; y: number }> = {};

  // Place main component centered around centerX
  const mainResult = layoutSubgraph(mainNodes, startNode?.id, endNode?.id);
  let curY = topY;
  let mainMaxRight = centerX + cardWidth / 2;
  let secondLayerY = topY + controlSize.height + vGap;

  mainResult.layers.forEach((layer, layerIdx) => {
    if (layerIdx === 1) {
      secondLayerY = curY;
    }
    const widths = layer.map((n) => sizeOf(n.id).width);
    const heights = layer.map((n) => sizeOf(n.id).height);
    const totalW =
      widths.reduce((sum, w) => sum + w, 0) + Math.max(0, layer.length - 1) * hGap;
    const layerH = Math.max(...heights, 36);

    let curX = Math.round(centerX - totalW / 2);
    layer.forEach((n, i) => {
      const yOffset = Math.round((layerH - heights[i]) / 2);
      positions[n.id] = { x: curX, y: Math.round(curY + yOffset) };
      mainMaxRight = Math.max(mainMaxRight, curX + widths[i]);
      curX += Math.round(widths[i] + hGap);
    });

    curY += Math.round(layerH + vGap);
  });

  // Place disconnected / newly added nodes neatly to the right of the main flow
  if (floatingNodes.length > 0) {
    const floatResult = layoutSubgraph(floatingNodes);
    const floatCenterX = Math.round(
      mainMaxRight + hGap + 32 + floatResult.maxLayerWidth / 2
    );
    let floatY = secondLayerY;

    for (const layer of floatResult.layers) {
      const widths = layer.map((n) => sizeOf(n.id).width);
      const heights = layer.map((n) => sizeOf(n.id).height);
      const totalW =
        widths.reduce((sum, w) => sum + w, 0) + Math.max(0, layer.length - 1) * hGap;
      const layerH = Math.max(...heights, 36);

      let curX = Math.round(floatCenterX - totalW / 2);
      layer.forEach((n, i) => {
        positions[n.id] = { x: curX, y: Math.round(floatY) };
        curX += Math.round(widths[i] + hGap);
      });

      floatY += Math.round(layerH + vGap);
    }
  }

  return positions;
}

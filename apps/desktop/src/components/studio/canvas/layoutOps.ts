import {
  inferNodeKind,
  type StudioEdgeData,
  type StudioNodeData,
} from "../studioModel";
import type {
  AlignMode,
  DistributeAxis,
  LayoutDirection,
  NodeRect,
  Point,
} from "./types";

const MAX_SLUG_LENGTH = 64;

/** 节点选区克隆入参。 */
export interface CloneNodeSelectionParams {
  selectedIds: string[];
  nodes: StudioNodeData[];
  edges: StudioEdgeData[];
  positions: Record<string, Point>;
  offset?: Point;
  existingNodeIds?: string[];
  existingEdgeIds?: string[];
}

/** 节点选区克隆结果，含新节点、重映射内部边、ID 映射及偏移坐标。 */
export interface CloneNodeSelectionResult {
  nodes: StudioNodeData[];
  edges: StudioEdgeData[];
  idMap: Record<string, string>;
  positions: Record<string, Point>;
}

/** 生成不与已有集合冲突且不超过 64 字符的唯一标识符。 */
function buildUniqueId(
  base: string,
  suffixTag: string,
  usedIds: Set<string>
): string {
  const stemBase = suffixTag ? `${base}-${suffixTag}` : base;
  const candidate0 = stemBase.slice(0, MAX_SLUG_LENGTH);
  if (!usedIds.has(candidate0)) {
    usedIds.add(candidate0);
    return candidate0;
  }

  let seq = 2;
  while (true) {
    const seqSuffix = `-${seq}`;
    const trimmedStem = stemBase.slice(0, MAX_SLUG_LENGTH - seqSuffix.length);
    const candidate = `${trimmedStem}${seqSuffix}`;
    if (!usedIds.has(candidate)) {
      usedIds.add(candidate);
      return candidate;
    }
    seq += 1;
  }
}

/** 对多选节点执行对齐操作，返回各节点新坐标（取整）。 */
export function alignNodeRects(
  rects: NodeRect[],
  mode: AlignMode
): Record<string, Point> {
  if (rects.length < 2) return {};
  const minX = Math.min(...rects.map((r) => r.x));
  const maxX = Math.max(...rects.map((r) => r.x + r.width));
  const minY = Math.min(...rects.map((r) => r.y));
  const maxY = Math.max(...rects.map((r) => r.y + r.height));
  const midX = (minX + maxX) / 2;
  const midY = (minY + maxY) / 2;

  const out: Record<string, Point> = {};
  for (const r of rects) {
    switch (mode) {
      case "left":
        out[r.id] = { x: Math.round(minX), y: Math.round(r.y) };
        break;
      case "centerX":
        out[r.id] = { x: Math.round(midX - r.width / 2), y: Math.round(r.y) };
        break;
      case "right":
        out[r.id] = { x: Math.round(maxX - r.width), y: Math.round(r.y) };
        break;
      case "top":
        out[r.id] = { x: Math.round(r.x), y: Math.round(minY) };
        break;
      case "centerY":
        out[r.id] = { x: Math.round(r.x), y: Math.round(midY - r.height / 2) };
        break;
      case "bottom":
        out[r.id] = { x: Math.round(r.x), y: Math.round(maxY - r.height) };
        break;
    }
  }
  return out;
}

/** 对 ≥ 3 个选中节点执行水平或垂直等距分布（保持首尾位置不变）。 */
export function distributeNodeRects(
  rects: NodeRect[],
  axis: DistributeAxis
): Record<string, Point> {
  if (rects.length < 3) return {};
  const sorted = [...rects].sort((a, b) =>
    axis === "horizontal" ? a.x - b.x : a.y - b.y
  );
  const first = sorted[0];
  const last = sorted[sorted.length - 1];
  const totalSpan =
    axis === "horizontal"
      ? last.x + last.width - first.x
      : last.y + last.height - first.y;
  const sumSize = sorted.reduce(
    (acc, r) => acc + (axis === "horizontal" ? r.width : r.height),
    0
  );
  const gap = (totalSpan - sumSize) / (sorted.length - 1);

  const out: Record<string, Point> = {};
  let cursor = axis === "horizontal" ? first.x : first.y;
  sorted.forEach((r, idx) => {
    if (idx === 0 || idx === sorted.length - 1) {
      out[r.id] = { x: Math.round(r.x), y: Math.round(r.y) };
    } else if (axis === "horizontal") {
      out[r.id] = { x: Math.round(cursor), y: Math.round(r.y) };
    } else {
      out[r.id] = { x: Math.round(r.x), y: Math.round(cursor) };
    }
    cursor += (axis === "horizontal" ? r.width : r.height) + gap;
  });
  return out;
}

/** 在边中点插入新节点后，若与下游节点间距不足则整体平移下游可达节点。 */
export function pushDownstreamPositions(params: {
  insertedRect: NodeRect;
  downstreamIds: string[];
  positions: Record<string, Point>;
  sizes: Record<string, { width: number; height: number }>;
  direction: LayoutDirection;
  gap?: number;
}): Record<string, Point> {
  const { insertedRect, downstreamIds, positions, sizes, direction } = params;
  const gap = params.gap ?? 56;
  const result: Record<string, Point> = {};
  let shift = 0;

  for (const id of downstreamIds) {
    const p = positions[id];
    if (!p) continue;
    const sz = sizes[id] ?? { width: 228, height: 134 };
    if (direction === "LR") {
      const crossOverlap =
        p.y < insertedRect.y + insertedRect.height + 24 &&
        p.y + sz.height > insertedRect.y - 24;
      if (crossOverlap) {
        const needed = insertedRect.x + insertedRect.width + gap - p.x;
        if (needed > shift) shift = needed;
      }
    } else {
      const crossOverlap =
        p.x < insertedRect.x + insertedRect.width + 24 &&
        p.x + sz.width > insertedRect.x - 24;
      if (crossOverlap) {
        const needed = insertedRect.y + insertedRect.height + gap - p.y;
        if (needed > shift) shift = needed;
      }
    }
  }

  if (shift <= 0) return result;
  for (const id of downstreamIds) {
    const p = positions[id];
    if (!p) continue;
    result[id] =
      direction === "LR"
        ? { x: Math.round(p.x + shift), y: Math.round(p.y) }
        : { x: Math.round(p.x), y: Math.round(p.y + shift) };
  }
  return result;
}

/** 在期望位置附近寻找不与已有节点重叠的空位（用于视口中心新增节点）。 */
export function findOpenNodePosition(
  desired: Point,
  size: { width: number; height: number },
  existing: NodeRect[],
  step = 40
): Point {
  const collides = (x: number, y: number): boolean =>
    existing.some(
      (r) =>
        x < r.x + r.width + 16 &&
        x + size.width + 16 > r.x &&
        y < r.y + r.height + 16 &&
        y + size.height + 16 > r.y
    );

  const startX = Math.round(desired.x);
  const startY = Math.round(desired.y);
  if (!collides(startX, startY)) {
    return { x: startX, y: startY };
  }
  for (let i = 1; i <= 20; i++) {
    const cx = startX + i * step;
    const cy = startY + i * step;
    if (!collides(cx, cy)) return { x: cx, y: cy };
  }
  return { x: startX + step, y: startY + step };
}

/** 克隆多选节点（过滤 start/end 控制节点），生成唯一 ID、克隆内部边并偏移坐标。 */
export function cloneNodeSelection(
  params: CloneNodeSelectionParams
): CloneNodeSelectionResult {
  const { selectedIds, nodes, edges, positions } = params;
  const offset = params.offset ?? { x: 32, y: 32 };

  const selectedSet = new Set(selectedIds);
  const targets = nodes.filter((n) => {
    if (!selectedSet.has(n.id)) return false;
    const kind = inferNodeKind(n);
    return kind !== "start" && kind !== "end";
  });

  if (targets.length === 0) {
    return { nodes: [], edges: [], idMap: {}, positions: {} };
  }

  const usedNodeIds = new Set(params.existingNodeIds ?? nodes.map((n) => n.id));
  const usedEdgeIds = new Set(params.existingEdgeIds ?? edges.map((e) => e.id));
  let nextOrder =
    nodes.reduce((max, n) => Math.max(max, n.order ?? 0), 0) + 1;

  // 先建立完整的旧 ID -> 新 ID 映射，确保后续重写 depends_on 与内部边一致
  const idMap: Record<string, string> = {};
  for (const orig of targets) {
    idMap[orig.id] = buildUniqueId(orig.id, "copy", usedNodeIds);
  }

  const clonedNodes: StudioNodeData[] = [];
  const clonedPositions: Record<string, Point> = {};

  for (const orig of targets) {
    const newId = idMap[orig.id];
    const copy = structuredClone(orig);
    copy.id = newId;
    copy.order = nextOrder;
    nextOrder += 1;
    copy.name = orig.name ? `${orig.name} (副本)` : `${newId} (副本)`;
    if (Array.isArray(copy.depends_on)) {
      copy.depends_on = copy.depends_on.map((dep) => idMap[dep] ?? dep);
    }
    clonedNodes.push(copy);

    const origPos = positions[orig.id];
    if (origPos) {
      clonedPositions[newId] = {
        x: Math.round(origPos.x + offset.x),
        y: Math.round(origPos.y + offset.y),
      };
    }
  }

  const clonedEdges: StudioEdgeData[] = [];
  for (const edge of edges) {
    const newSource = idMap[edge.source];
    const newTarget = idMap[edge.target];
    if (!newSource || !newTarget) continue;

    const edgeCopy = structuredClone(edge);
    edgeCopy.id = buildUniqueId(`e-${newSource}-${newTarget}`, "", usedEdgeIds);
    edgeCopy.source = newSource;
    edgeCopy.target = newTarget;
    clonedEdges.push(edgeCopy);
  }

  return {
    nodes: clonedNodes,
    edges: clonedEdges,
    idMap,
    positions: clonedPositions,
  };
}

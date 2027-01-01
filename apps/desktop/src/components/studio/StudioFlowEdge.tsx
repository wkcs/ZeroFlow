import { memo } from "react";
import {
  BaseEdge,
  EdgeLabelRenderer,
  Position,
  useInternalNode,
  type Edge,
  type EdgeProps,
} from "@xyflow/react";
import { Plus } from "lucide-react";
import {
  buildFallbackEdgeRoute,
  buildRoundedOrthogonalPath,
  buildSmoothBezierPath,
  midpointOfPolyline,
  shouldUseSmoothBezier,
  snapOrthogonalRouteEndpoints,
} from "./canvas/edgeRouter";
import type { LayoutDirection, NodeRect, Point } from "./canvas/types";

export interface StudioFlowEdgeData extends Record<string, unknown> {
  tone?: string;
  label?: string;
  direction?: LayoutDirection;
  routePoints?: Point[];
  labelPos?: Point;
  laneIndex?: number;
  selfLoopIndex?: number;
  dimmed?: boolean;
  focused?: boolean;
  obstacles?: NodeRect[];
  onSelectEdge?: (edgeId: string) => void;
  onInsertNodeOnEdge?: (edgeId: string) => void;
}

export type StudioFlowEdgeType = Edge<StudioFlowEdgeData, "studioEdge">;

/** 计算点到折线的最短距离，用于判定预计算标签/加号是否仍贴合当前路径。 */
function distanceToPolyline(p: Point, points: Point[]): number {
  let min = Infinity;
  for (let i = 0; i < points.length - 1; i++) {
    const a = points[i];
    const b = points[i + 1];
    const dx = b.x - a.x;
    const dy = b.y - a.y;
    const lenSq = dx * dx + dy * dy;
    let t = 0;
    if (lenSq > 0) {
      t = Math.max(0, Math.min(1, ((p.x - a.x) * dx + (p.y - a.y) * dy) / lenSq));
    }
    const d = Math.hypot(p.x - (a.x + t * dx), p.y - (a.y + t * dy));
    if (d < min) min = d;
  }
  return min;
}

export const StudioFlowEdge = memo(function StudioFlowEdge({
  id,
  source,
  target,
  sourceX,
  sourceY,
  targetX,
  targetY,
  sourcePosition,
  markerEnd,
  style,
  selected,
  data,
}: EdgeProps<StudioFlowEdgeType>) {
  const srcNode = useInternalNode(source);
  const tgtNode = useInternalNode(target);

  const direction: LayoutDirection =
    data?.direction ??
    (sourcePosition === Position.Left || sourcePosition === Position.Right ? "LR" : "TB");

  const isSelfLoop = source === target;
  let edgePath: string;
  let labelX: number;
  let labelY: number;

  const hasValidPrecomputed = (() => {
    if (isSelfLoop || !Array.isArray(data?.routePoints) || data.routePoints.length < 2) {
      return false;
    }
    const first = data.routePoints[0];
    const last = data.routePoints[data.routePoints.length - 1];
    // 偏差过大（如旧版 layout.json 与实际节点尺寸不匹配）时自动回退至实时避障路由
    return (
      Math.hypot(first.x - sourceX, first.y - sourceY) <= 48 &&
      Math.hypot(last.x - targetX, last.y - targetY) <= 48
    );
  })();

  const liveRects: NodeRect[] = [
    ...(srcNode
      ? [
          {
            id: source,
            x: srcNode.internals.positionAbsolute.x,
            y: srcNode.internals.positionAbsolute.y,
            width: srcNode.measured.width ?? 228,
            height: srcNode.measured.height ?? 134,
          },
        ]
      : []),
    ...(tgtNode && target !== source
      ? [
          {
            id: target,
            x: tgtNode.internals.positionAbsolute.x,
            y: tgtNode.internals.positionAbsolute.y,
            width: tgtNode.measured.width ?? 228,
            height: tgtNode.measured.height ?? 134,
          },
        ]
      : []),
  ];
  const liveIds = new Set(liveRects.map((r) => r.id));
  const obstacles: NodeRect[] =
    Array.isArray(data?.obstacles) && data.obstacles.length > 0
      ? [...data.obstacles.filter((r) => !liveIds.has(r.id)), ...liveRects]
      : liveRects;

  // 第一级：无中间节点阻挡的前向常规边，统一采用平滑三次贝塞尔曲线，消除生硬直角与锯齿折弯
  const useBezier = shouldUseSmoothBezier(
    source,
    target,
    { x: sourceX, y: sourceY },
    { x: targetX, y: targetY },
    direction,
    obstacles
  );

  if (useBezier) {
    const bezier = buildSmoothBezierPath(
      { x: sourceX, y: sourceY },
      { x: targetX, y: targetY },
      direction
    );
    edgePath = bezier.path;
    const hasLabelText = typeof data?.label === "string" && data.label.trim().length > 0;
    const usePrecomputedLabel =
      hasLabelText &&
      data?.labelPos &&
      Math.hypot(data.labelPos.x - bezier.mid.x, data.labelPos.y - bezier.mid.y) <= 44;
    labelX = usePrecomputedLabel && data?.labelPos ? data.labelPos.x : bezier.mid.x;
    labelY = usePrecomputedLabel && data?.labelPos ? data.labelPos.y : bezier.mid.y;
  } else if (hasValidPrecomputed && data?.routePoints) {
    // 第二级：跨层绕障/返工回边复用预计算通道，并升级为 24px 大圆弧柔顺轨道
    const snapped = snapOrthogonalRouteEndpoints(
      data.routePoints,
      { x: sourceX, y: sourceY },
      { x: targetX, y: targetY },
      direction
    );
    edgePath = buildRoundedOrthogonalPath(snapped, 24);
    const hasLabelText = typeof data?.label === "string" && data.label.trim().length > 0;
    const polyMid = midpointOfPolyline(snapped);
    const labelPoint =
      hasLabelText && data.labelPos && distanceToPolyline(data.labelPos, snapped) <= 52
        ? data.labelPos
        : polyMid;
    labelX = labelPoint.x;
    labelY = labelPoint.y;
  } else {
    // 第三级：自环、拖动后或缺少预计算路由时，使用实时避障多轨路由 + 24px 大圆弧
    const route = buildFallbackEdgeRoute({
      edgeId: id,
      source,
      target,
      sourcePos: { x: sourceX, y: sourceY },
      targetPos: { x: targetX, y: targetY },
      direction,
      obstacles,
      laneIndex: data?.laneIndex ?? 0,
      selfLoopIndex: data?.selfLoopIndex ?? 0,
    });

    edgePath = buildRoundedOrthogonalPath(route.points, 24);
    const labelPoint = route.labelPos ?? midpointOfPolyline(route.points);
    labelX = labelPoint.x;
    labelY = labelPoint.y;
  }

  const labelText = typeof data?.label === "string" ? data.label.trim() : "";
  const tone = data?.tone ?? "next";
  // 非 error 边（含长边、跨层边与回边）均允许在 hover 或选中时插入节点，仅排除自环
  const canInsert = Boolean(data?.onInsertNodeOnEdge) && tone !== "error" && !isSelfLoop;

  return (
    <>
      <BaseEdge
        id={id}
        path={edgePath}
        markerEnd={markerEnd}
        style={style}
        interactionWidth={20}
      />
      {(labelText || canInsert) && (
        <EdgeLabelRenderer>
          <div
            className={`zf-studio-edge-overlay nodrag nopan ${data?.dimmed ? "is-dimmed" : ""}`.trim()}
            style={{
              transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)`,
            }}
          >
            {labelText &&
              (data?.onSelectEdge ? (
                <button
                  type="button"
                  className={`zf-studio-edge-label is-${tone} ${selected ? "is-selected" : ""}`.trim()}
                  onClick={(e) => {
                    e.stopPropagation();
                    data.onSelectEdge?.(id);
                  }}
                >
                  {labelText}
                </button>
              ) : (
                <span className={`zf-studio-edge-label is-${tone} is-readonly`.trim()}>
                  {labelText}
                </span>
              ))}
            {canInsert && (
              <button
                type="button"
                className={`zf-studio-edge-insert-btn ${selected ? "is-visible" : ""}`.trim()}
                title="在此连线中点插入新任务节点"
                aria-label="在此连线中点插入新任务节点"
                onClick={(e) => {
                  e.stopPropagation();
                  data?.onInsertNodeOnEdge?.(id);
                }}
              >
                <Plus size={11} />
              </button>
            )}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
});

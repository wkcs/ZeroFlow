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
  midpointOfPolyline,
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

  if (hasValidPrecomputed && data?.routePoints) {
    // 第一级：复用预计算正交折线，并将首末点精准吸附到 React Flow 真实 Handle 圆心
    const snapped = snapOrthogonalRouteEndpoints(
      data.routePoints,
      { x: sourceX, y: sourceY },
      { x: targetX, y: targetY },
      direction
    );
    edgePath = buildRoundedOrthogonalPath(snapped, 10);
    const labelPoint = data.labelPos ?? midpointOfPolyline(snapped);
    labelX = labelPoint.x;
    labelY = labelPoint.y;
  } else {
    // 第二级：自环、拖动后、偏差过大或缺少预计算路由时，使用实时避障多轨正交路由器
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

    edgePath = buildRoundedOrthogonalPath(route.points, 10);
    const labelPoint = data?.labelPos ?? route.labelPos ?? midpointOfPolyline(route.points);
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

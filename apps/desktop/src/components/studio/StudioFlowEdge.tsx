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

  let edgePath: string;
  let labelX: number;
  let labelY: number;

  if (Array.isArray(data?.routePoints) && data.routePoints.length >= 2) {
    // 第一级：复用布局引擎预计算好的正交避障折线
    edgePath = buildRoundedOrthogonalPath(data.routePoints, 10);
    const labelPoint = data.labelPos ?? midpointOfPolyline(data.routePoints);
    labelX = labelPoint.x;
    labelY = labelPoint.y;
  } else {
    // 第二级：拖动后或缺少预计算路由时，使用实时避障多轨正交路由器
    const obstacles: NodeRect[] =
      Array.isArray(data?.obstacles) && data.obstacles.length > 0
        ? data.obstacles
        : [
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
  const isSelfLoop = source === target;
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

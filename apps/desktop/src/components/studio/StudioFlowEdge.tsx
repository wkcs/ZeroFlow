import { memo } from "react";
import {
  BaseEdge,
  EdgeLabelRenderer,
  getSmoothStepPath,
  useInternalNode,
  type Edge,
  type EdgeProps,
} from "@xyflow/react";
import { Plus } from "lucide-react";

export interface StudioFlowEdgeData extends Record<string, unknown> {
  tone?: string;
  label?: string;
  onSelectEdge?: (edgeId: string) => void;
  onInsertNodeOnEdge?: (edgeId: string) => void;
}

export type StudioFlowEdgeType = Edge<StudioFlowEdgeData, "studioEdge">;

function buildBackEdgePath(
  sourceX: number,
  sourceY: number,
  targetX: number,
  targetY: number,
  sideX: number
): { path: string; labelX: number; labelY: number } {
  const drop = 24;
  const rise = 26;
  const r = 10;

  const y1 = sourceY + drop;
  const y2 = targetY - rise;
  const goingRight = sideX >= sourceX;
  const dir1 = goingRight ? 1 : -1;
  const dir2 = targetX <= sideX ? -1 : 1;

  const sx1 = sideX - dir1 * r;
  const sx2 = sideX + dir2 * r;

  const path = [
    `M ${sourceX} ${sourceY}`,
    `L ${sourceX} ${y1 - r}`,
    `Q ${sourceX} ${y1} ${sourceX + dir1 * r} ${y1}`,
    `L ${sx1} ${y1}`,
    `Q ${sideX} ${y1} ${sideX} ${y1 - r}`,
    `L ${sideX} ${y2 + r}`,
    `Q ${sideX} ${y2} ${sx2} ${y2}`,
    `L ${targetX - dir2 * r} ${y2}`,
    `Q ${targetX} ${y2} ${targetX} ${y2 + r}`,
    `L ${targetX} ${targetY}`,
  ].join(" ");

  return {
    path,
    labelX: sideX,
    labelY: (y1 + y2) / 2,
  };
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
  targetPosition,
  markerEnd,
  style,
  selected,
  data,
}: EdgeProps<StudioFlowEdgeType>) {
  const srcNode = useInternalNode(source);
  const tgtNode = useInternalNode(target);

  const isBackEdge = targetY <= sourceY + 12;

  let edgePath: string;
  let labelX: number;
  let labelY: number;

  if (isBackEdge) {
    const srcRight = srcNode
      ? srcNode.internals.positionAbsolute.x + (srcNode.measured.width ?? 228)
      : sourceX + 120;
    const tgtRight = tgtNode
      ? tgtNode.internals.positionAbsolute.x + (tgtNode.measured.width ?? 228)
      : targetX + 120;
    const sideX = Math.max(srcRight, tgtRight, sourceX + 40, targetX + 40) + 42;
    const built = buildBackEdgePath(sourceX, sourceY, targetX, targetY, sideX);
    edgePath = built.path;
    labelX = built.labelX;
    labelY = built.labelY;
  } else if (Math.abs(sourceX - targetX) <= 3) {
    const midX = (sourceX + targetX) / 2;
    edgePath = `M ${sourceX} ${sourceY} L ${targetX} ${targetY}`;
    labelX = midX;
    labelY = (sourceY + targetY) / 2;
  } else {
    const [path, lx, ly] = getSmoothStepPath({
      sourceX,
      sourceY,
      sourcePosition,
      targetX,
      targetY,
      targetPosition,
      borderRadius: 12,
      offset: 20,
    });
    edgePath = path;
    labelX = lx;
    labelY = ly;
  }

  const labelText = typeof data?.label === "string" ? data.label.trim() : "";
  const tone = data?.tone ?? "next";
  const canInsert = Boolean(data?.onInsertNodeOnEdge) && tone !== "error" && !isBackEdge;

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
            className="zf-studio-edge-overlay nodrag nopan"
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

import { ViewportPortal } from "@xyflow/react";
import type { SnapGuide } from "./types";

interface Props {
  guides: SnapGuide[];
}

/** 在画布视口坐标系内渲染拖拽智能对齐参考线。 */
export function SnapGuidesOverlay({ guides }: Props) {
  if (guides.length === 0) return null;
  return (
    <ViewportPortal>
      <div className="zf-snap-guides-layer" aria-hidden="true">
        {guides.map((g, idx) =>
          g.axis === "x" ? (
            <div
              key={`x-${g.value}-${idx}`}
              className="zf-snap-guide is-vertical"
              style={{ left: g.value }}
            />
          ) : (
            <div
              key={`y-${g.value}-${idx}`}
              className="zf-snap-guide is-horizontal"
              style={{ top: g.value }}
            />
          )
        )}
      </div>
    </ViewportPortal>
  );
}

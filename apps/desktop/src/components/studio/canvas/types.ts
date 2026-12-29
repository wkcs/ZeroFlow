/** 画布自动布局与交互编辑共享类型定义。 */

export type LayoutDirection = "TB" | "LR";

export interface Point {
  x: number;
  y: number;
}

export interface NodeRect {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface EdgeRoute {
  points: Point[];
  labelPos?: Point;
}

export interface SnapGuide {
  axis: "x" | "y";
  value: number;
}

export type AlignMode =
  | "left"
  | "centerX"
  | "right"
  | "top"
  | "centerY"
  | "bottom";

export type DistributeAxis = "horizontal" | "vertical";

export interface LayoutJsonV1 {
  schema: "zeroflow-layout/v1";
  direction?: LayoutDirection;
  nodes: Record<string, { x: number; y: number; collapsed?: boolean }>;
  edgeRoutes?: Record<string, EdgeRoute>;
}

export interface CanvasHistorySnapshot {
  yaml: string;
  positions: Record<string, Point>;
  direction: LayoutDirection;
  edgeRoutes: Record<string, EdgeRoute>;
}

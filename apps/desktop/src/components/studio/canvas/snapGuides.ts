import type { NodeRect, SnapGuide } from "./types";

/** 智能吸附与网格对齐配置项。 */
export interface SnapOptions {
  /** 当前画布缩放比例，用于按比例自适应屏幕像素阈值。 */
  zoom?: number;
  /** 屏幕坐标系下的吸附触发阈值（px），默认 6。 */
  threshold?: number;
  /** 是否开启网格吸附（开启后优先对齐栅格且不产出对象对齐参考线）。 */
  gridEnabled?: boolean;
  /** 网格栅格步长（px），默认 8。 */
  gridSize?: number;
}

/** 在单轴（X 或 Y）上查找与其余节点边缘/中心线最接近的吸附位置。 */
function findBestAxisSnap(
  origin: number,
  size: number,
  targetTriples: ReadonlyArray<readonly [number, number, number]>,
  threshold: number
): { snappedOrigin: number; guideValue: number | null } {
  const dragAnchors = [
    { offset: 0, value: origin },
    { offset: size / 2, value: origin + size / 2 },
    { offset: size, value: origin + size },
  ];

  let bestDiff = Number.POSITIVE_INFINITY;
  let snappedOrigin = origin;
  let guideValue: number | null = null;

  for (const targets of targetTriples) {
    for (const anchor of dragAnchors) {
      for (const target of targets) {
        const diff = Math.abs(anchor.value - target);
        if (diff <= threshold && diff < bestDiff) {
          bestDiff = diff;
          snappedOrigin = target - anchor.offset;
          guideValue = target;
        }
      }
    }
  }

  return { snappedOrigin, guideValue };
}

/** 计算拖拽节点时的智能参考线吸附或网格对齐坐标（所有输出取整）。 */
export function computeSnapPosition(
  dragging: NodeRect,
  others: NodeRect[],
  options: SnapOptions = {}
): { x: number; y: number; guides: SnapGuide[] } {
  const zoom = Math.max(0.25, options.zoom ?? 1);
  const threshold = Math.max(4, (options.threshold ?? 6) / zoom);
  const gridEnabled = Boolean(options.gridEnabled);
  const gridSize = Math.max(4, options.gridSize ?? 8);

  if (gridEnabled) {
    return {
      x: Math.round(dragging.x / gridSize) * gridSize,
      y: Math.round(dragging.y / gridSize) * gridSize,
      guides: [],
    };
  }

  const peerXTriples: Array<readonly [number, number, number]> = [];
  const peerYTriples: Array<readonly [number, number, number]> = [];
  for (const o of others) {
    if (o.id === dragging.id) continue;
    peerXTriples.push([o.x, o.x + o.width / 2, o.x + o.width]);
    peerYTriples.push([o.y, o.y + o.height / 2, o.y + o.height]);
  }

  const snapX = findBestAxisSnap(dragging.x, dragging.width, peerXTriples, threshold);
  const snapY = findBestAxisSnap(dragging.y, dragging.height, peerYTriples, threshold);

  const guides: SnapGuide[] = [];
  if (snapX.guideValue !== null) {
    guides.push({ axis: "x", value: Math.round(snapX.guideValue) });
  }
  if (snapY.guideValue !== null) {
    guides.push({ axis: "y", value: Math.round(snapY.guideValue) });
  }

  return {
    x: Math.round(snapX.snappedOrigin),
    y: Math.round(snapY.snappedOrigin),
    guides,
  };
}

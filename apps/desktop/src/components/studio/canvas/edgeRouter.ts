import type { EdgeRoute, LayoutDirection, NodeRect, Point } from "./types";

/** 参与回边分轨计算的可路由连线描述。 */
export interface RoutableEdge {
  id: string;
  source: string;
  target: string;
  sx: number;
  sy: number;
  tx: number;
  ty: number;
}

/** 实时避障正交路由器的入参。 */
export interface FallbackRouteParams {
  edgeId: string;
  source: string;
  target: string;
  sourcePos: Point;
  targetPos: Point;
  direction: LayoutDirection;
  obstacles: NodeRect[];
  laneIndex?: number;
  selfLoopIndex?: number;
}

/** 需要做防碰撞排布的边标签包围信息。 */
export interface EdgeLabelBox {
  id: string;
  x: number;
  y: number;
  text: string;
}

/** 去除连续重复点并合并同轴共线中间点，避免生成多余折点与零半径圆角。 */
function dedupeAndSimplify(points: Point[]): Point[] {
  const deduped: Point[] = [];
  for (const p of points) {
    const prev = deduped[deduped.length - 1];
    if (!prev || Math.abs(prev.x - p.x) > 0.5 || Math.abs(prev.y - p.y) > 0.5) {
      deduped.push({ x: p.x, y: p.y });
    }
  }
  if (deduped.length <= 2) return deduped;

  const out: Point[] = [deduped[0]];
  for (let i = 1; i < deduped.length - 1; i++) {
    const a = out[out.length - 1];
    const b = deduped[i];
    const c = deduped[i + 1];
    const sameX = Math.abs(a.x - b.x) < 0.5 && Math.abs(b.x - c.x) < 0.5;
    const sameY = Math.abs(a.y - b.y) < 0.5 && Math.abs(b.y - c.y) < 0.5;
    if (!sameX && !sameY) {
      out.push(b);
    }
  }
  out.push(deduped[deduped.length - 1]);
  return out;
}

/** 将折线点序列转换为带大圆弧过渡的 SVG path 字符串。 */
export function buildRoundedOrthogonalPath(
  rawPoints: Point[],
  borderRadius = 24
): string {
  const pts = dedupeAndSimplify(rawPoints);
  if (pts.length === 0) return "";
  if (pts.length === 1) return `M ${pts[0].x} ${pts[0].y}`;
  if (pts.length === 2) {
    return `M ${pts[0].x} ${pts[0].y} L ${pts[1].x} ${pts[1].y}`;
  }

  const parts: string[] = [`M ${pts[0].x} ${pts[0].y}`];
  for (let i = 1; i < pts.length - 1; i++) {
    const prev = pts[i - 1];
    const curr = pts[i];
    const next = pts[i + 1];
    const d1 = Math.hypot(curr.x - prev.x, curr.y - prev.y);
    const d2 = Math.hypot(next.x - curr.x, next.y - curr.y);
    const r = Math.min(borderRadius, d1 / 2, d2 / 2);
    if (r < 0.5) {
      parts.push(`L ${curr.x} ${curr.y}`);
      continue;
    }
    const p1x = curr.x - ((curr.x - prev.x) / d1) * r;
    const p1y = curr.y - ((curr.y - prev.y) / d1) * r;
    const p2x = curr.x + ((next.x - curr.x) / d2) * r;
    const p2y = curr.y + ((next.y - curr.y) / d2) * r;
    parts.push(`L ${p1x} ${p1y}`);
    parts.push(`Q ${curr.x} ${curr.y} ${p2x} ${p2y}`);
  }
  const last = pts[pts.length - 1];
  parts.push(`L ${last.x} ${last.y}`);
  return parts.join(" ");
}

/** 计算折线路径中点（按累计长度取 50% 位置）。 */
export function midpointOfPolyline(points: Point[]): Point {
  if (points.length === 0) return { x: 0, y: 0 };
  if (points.length === 1) return points[0];
  let total = 0;
  for (let i = 0; i < points.length - 1; i++) {
    total += Math.hypot(points[i + 1].x - points[i].x, points[i + 1].y - points[i].y);
  }
  const half = total / 2;
  let acc = 0;
  for (let i = 0; i < points.length - 1; i++) {
    const a = points[i];
    const b = points[i + 1];
    const seg = Math.hypot(b.x - a.x, b.y - a.y);
    if (acc + seg >= half && seg > 0) {
      const t = (half - acc) / seg;
      return { x: a.x + (b.x - a.x) * t, y: a.y + (b.y - a.y) * t };
    }
    acc += seg;
  }
  return points[Math.floor(points.length / 2)];
}

/** 采样三次贝塞尔曲线上参数 t ∈ [0, 1] 处的精确坐标点。 */
export function sampleCubicBezierPoint(
  p0: Point,
  c1: Point,
  c2: Point,
  p3: Point,
  t = 0.5
): Point {
  const u = 1 - t;
  const tt = t * t;
  const uu = u * u;
  const uuu = uu * u;
  const ttt = tt * t;
  return {
    x: uuu * p0.x + 3 * uu * t * c1.x + 3 * u * tt * c2.x + ttt * p3.x,
    y: uuu * p0.y + 3 * uu * t * c1.y + 3 * u * tt * c2.y + ttt * p3.y,
  };
}

/**
 * 构建前向常规连线的平滑三次贝塞尔曲线与精确中点：
 * - 两端口主轴近乎共线（偏移 <= 2px）时绘制利落直线；
 * - 否则按主轴间距动态计算柔和张力，输出丝滑自然的 S 弧线，告别锯齿折角。
 */
export function buildSmoothBezierPath(
  sourcePos: Point,
  targetPos: Point,
  direction: LayoutDirection
): { path: string; mid: Point } {
  if (direction === "LR") {
    if (Math.abs(sourcePos.y - targetPos.y) <= 2) {
      return {
        path: `M ${sourcePos.x} ${sourcePos.y} L ${targetPos.x} ${targetPos.y}`,
        mid: {
          x: (sourcePos.x + targetPos.x) / 2,
          y: (sourcePos.y + targetPos.y) / 2,
        },
      };
    }
    const span = Math.abs(targetPos.x - sourcePos.x);
    const offset = Math.max(36, Math.min(120, span * 0.45));
    const c1: Point = { x: sourcePos.x + offset, y: sourcePos.y };
    const c2: Point = { x: targetPos.x - offset, y: targetPos.y };
    return {
      path: `M ${sourcePos.x} ${sourcePos.y} C ${c1.x} ${c1.y} ${c2.x} ${c2.y} ${targetPos.x} ${targetPos.y}`,
      mid: sampleCubicBezierPoint(sourcePos, c1, c2, targetPos, 0.5),
    };
  }

  if (Math.abs(sourcePos.x - targetPos.x) <= 2) {
    return {
      path: `M ${sourcePos.x} ${sourcePos.y} L ${targetPos.x} ${targetPos.y}`,
      mid: {
        x: (sourcePos.x + targetPos.x) / 2,
        y: (sourcePos.y + targetPos.y) / 2,
      },
    };
  }
  const span = Math.abs(targetPos.y - sourcePos.y);
  const offset = Math.max(36, Math.min(120, span * 0.45));
  const c1: Point = { x: sourcePos.x, y: sourcePos.y + offset };
  const c2: Point = { x: targetPos.x, y: targetPos.y - offset };
  return {
    path: `M ${sourcePos.x} ${sourcePos.y} C ${c1.x} ${c1.y} ${c2.x} ${c2.y} ${targetPos.x} ${targetPos.y}`,
    mid: sampleCubicBezierPoint(sourcePos, c1, c2, targetPos, 0.5),
  };
}

/**
 * 判断连线是否适合使用平滑三次贝塞尔曲线：
 * - 排除自环边与回边（返工边需外侧大圆弧轨道）；
 * - 校验曲线包围采样点不穿过任何第三方节点卡片，避免遮挡节点内容。
 */
export function shouldUseSmoothBezier(
  source: string,
  target: string,
  sourcePos: Point,
  targetPos: Point,
  direction: LayoutDirection,
  obstacles: NodeRect[]
): boolean {
  if (source === target) return false;
  const isForward =
    direction === "LR"
      ? targetPos.x > sourcePos.x + 12
      : targetPos.y > sourcePos.y + 12;
  if (!isForward) return false;

  const otherRects = obstacles.filter((r) => r.id !== source && r.id !== target);
  if (otherRects.length === 0) return true;

  const span =
    direction === "LR"
      ? Math.abs(targetPos.x - sourcePos.x)
      : Math.abs(targetPos.y - sourcePos.y);
  const offset = Math.max(36, Math.min(120, span * 0.45));
  const c1: Point =
    direction === "LR"
      ? { x: sourcePos.x + offset, y: sourcePos.y }
      : { x: sourcePos.x, y: sourcePos.y + offset };
  const c2: Point =
    direction === "LR"
      ? { x: targetPos.x - offset, y: targetPos.y }
      : { x: targetPos.x, y: targetPos.y - offset };

  // 沿曲线等距采样 9 段折线，若任意段穿过第三方节点带外扩边距的包围盒，则回退大圆弧避障路由
  const pad = 12;
  const samples = 9;
  let prev = sourcePos;
  for (let i = 1; i <= samples; i++) {
    const curr = sampleCubicBezierPoint(sourcePos, c1, c2, targetPos, i / samples);
    for (const rect of otherRects) {
      if (segmentHitsRect(prev, curr, rect, pad)) {
        return false;
      }
    }
    prev = curr;
  }
  return true;
}

/** 自环专用圆角回路，多条自环按 loopIndex 递增外侧偏移。 */
export function buildSelfLoopRoute(
  rect: NodeRect,
  sourcePos: Point,
  targetPos: Point,
  direction: LayoutDirection,
  loopIndex = 0
): EdgeRoute {
  const pad = 32 + loopIndex * 22;
  const stub = 22 + loopIndex * 12;

  if (direction === "LR") {
    const outX = Math.max(sourcePos.x, rect.x + rect.width) + stub;
    const topY = rect.y - pad;
    const inX = Math.min(targetPos.x, rect.x) - stub;
    const points: Point[] = [
      sourcePos,
      { x: outX, y: sourcePos.y },
      { x: outX, y: topY },
      { x: inX, y: topY },
      { x: inX, y: targetPos.y },
      targetPos,
    ];
    return { points, labelPos: { x: (outX + inX) / 2, y: topY } };
  }

  const dropY = Math.max(sourcePos.y, rect.y + rect.height) + stub;
  const sideX = rect.x + rect.width + pad;
  const riseY = Math.min(targetPos.y, rect.y) - stub;
  const points: Point[] = [
    sourcePos,
    { x: sourcePos.x, y: dropY },
    { x: sideX, y: dropY },
    { x: sideX, y: riseY },
    { x: targetPos.x, y: riseY },
    targetPos,
  ];
  return { points, labelPos: { x: sideX, y: (dropY + riseY) / 2 } };
}

/** 为同一作用域内的所有回边分配互不重叠的 laneIndex。 */
export function assignBackEdgeLanes(
  edges: RoutableEdge[],
  direction: LayoutDirection
): Record<string, number> {
  const backEdges = edges.filter((e) => {
    if (e.source === e.target) return false;
    return direction === "LR" ? e.tx <= e.sx + 12 : e.ty <= e.sy + 12;
  });

  // 按主轴起点、目标坐标和 ID 稳定排序，确保同作用域每次布局轨道一致
  backEdges.sort((a, b) => {
    const primary = direction === "LR" ? a.sx - b.sx : a.sy - b.sy;
    if (Math.abs(primary) > 1) return primary;
    const secondary = direction === "LR" ? a.tx - b.tx : a.ty - b.ty;
    if (Math.abs(secondary) > 1) return secondary;
    return a.id.localeCompare(b.id);
  });

  const lanes: Record<string, number> = {};
  backEdges.forEach((e, idx) => {
    lanes[e.id] = idx;
  });
  return lanes;
}

/** 判断线段是否穿过带外扩边距的节点矩形包围盒。 */
function segmentHitsRect(a: Point, b: Point, rect: NodeRect, pad: number): boolean {
  const rx1 = rect.x - pad;
  const ry1 = rect.y - pad;
  const rx2 = rect.x + rect.width + pad;
  const ry2 = rect.y + rect.height + pad;
  const minX = Math.min(a.x, b.x);
  const maxX = Math.max(a.x, b.x);
  const minY = Math.min(a.y, b.y);
  const maxY = Math.max(a.y, b.y);

  if (Math.abs(a.x - b.x) < 0.5) {
    return a.x > rx1 && a.x < rx2 && maxY > ry1 && minY < ry2;
  }
  if (Math.abs(a.y - b.y) < 0.5) {
    return a.y > ry1 && a.y < ry2 && maxX > rx1 && minX < rx2;
  }
  return maxX > rx1 && minX < rx2 && maxY > ry1 && minY < ry2;
}

/** 拖动后或缺少 ELK 路由时的实时避障多轨正交路由器。 */
export function buildFallbackEdgeRoute(params: FallbackRouteParams): EdgeRoute {
  const {
    source,
    target,
    sourcePos,
    targetPos,
    direction,
    obstacles,
    laneIndex = 0,
    selfLoopIndex = 0,
  } = params;

  const srcRect = obstacles.find((o) => o.id === source);
  const tgtRect = obstacles.find((o) => o.id === target);
  const otherRects = obstacles.filter((o) => o.id !== source && o.id !== target);

  if (source === target && srcRect) {
    return buildSelfLoopRoute(srcRect, sourcePos, targetPos, direction, selfLoopIndex);
  }

  const isBackEdge =
    direction === "LR"
      ? targetPos.x <= sourcePos.x + 12
      : targetPos.y <= sourcePos.y + 12;

  // 回边：按 laneIndex 分配独立外侧通道与错开的出入转折高度
  if (isBackEdge) {
    const laneOffset = 40 + laneIndex * 20;
    const stubOffset = 20 + (laneIndex % 4) * 14;

    if (direction === "LR") {
      const topEdges = [
        sourcePos.y - 60,
        targetPos.y - 60,
        ...(srcRect ? [srcRect.y] : []),
        ...(tgtRect ? [tgtRect.y] : []),
      ];
      for (const r of otherRects) {
        const minX = Math.min(sourcePos.x, targetPos.x);
        const maxX = Math.max(sourcePos.x, targetPos.x);
        if (r.x + r.width >= minX - 24 && r.x <= maxX + 24) {
          topEdges.push(r.y);
        }
      }
      const corridorY = Math.min(...topEdges) - laneOffset;
      const outX = sourcePos.x + stubOffset;
      const inX = targetPos.x - stubOffset;
      const points: Point[] = [
        sourcePos,
        { x: outX, y: sourcePos.y },
        { x: outX, y: corridorY },
        { x: inX, y: corridorY },
        { x: inX, y: targetPos.y },
        targetPos,
      ];
      return { points, labelPos: { x: (outX + inX) / 2, y: corridorY } };
    }

    const rightEdges = [
      sourcePos.x + 60,
      targetPos.x + 60,
      ...(srcRect ? [srcRect.x + srcRect.width] : []),
      ...(tgtRect ? [tgtRect.x + tgtRect.width] : []),
    ];
    for (const r of otherRects) {
      const minY = Math.min(sourcePos.y, targetPos.y);
      const maxY = Math.max(sourcePos.y, targetPos.y);
      if (r.y + r.height >= minY - 24 && r.y <= maxY + 24) {
        rightEdges.push(r.x + r.width);
      }
    }
    const sideX = Math.max(...rightEdges) + laneOffset;
    const dropY = sourcePos.y + stubOffset;
    const riseY = targetPos.y - stubOffset;
    const points: Point[] = [
      sourcePos,
      { x: sourcePos.x, y: dropY },
      { x: sideX, y: dropY },
      { x: sideX, y: riseY },
      { x: targetPos.x, y: riseY },
      targetPos,
    ];
    return { points, labelPos: { x: sideX, y: (dropY + riseY) / 2 } };
  }

  // 前向边：先尝试标准 3 段正交折线（接近共线时直连）
  const pad = 16;
  const candidate: Point[] =
    direction === "LR"
      ? (() => {
          const midX = (sourcePos.x + targetPos.x) / 2;
          return Math.abs(sourcePos.y - targetPos.y) <= 3
            ? [sourcePos, targetPos]
            : [
                sourcePos,
                { x: midX, y: sourcePos.y },
                { x: midX, y: targetPos.y },
                targetPos,
              ];
        })()
      : (() => {
          const midY = (sourcePos.y + targetPos.y) / 2;
          return Math.abs(sourcePos.x - targetPos.x) <= 3
            ? [sourcePos, targetPos]
            : [
                sourcePos,
                { x: sourcePos.x, y: midY },
                { x: targetPos.x, y: midY },
                targetPos,
              ];
        })();

  const blocking = otherRects.filter((r) => {
    for (let i = 0; i < candidate.length - 1; i++) {
      if (segmentHitsRect(candidate[i], candidate[i + 1], r, pad)) return true;
    }
    return false;
  });

  if (blocking.length === 0) {
    return { points: candidate, labelPos: midpointOfPolyline(candidate) };
  }

  // 有障碍时，从阻挡矩形外侧更近的一边绕行
  const lanePad = 24 + (laneIndex % 3) * 16;
  if (direction === "LR") {
    const topY = Math.min(...blocking.map((r) => r.y)) - lanePad;
    const botY = Math.max(...blocking.map((r) => r.y + r.height)) + lanePad;
    const avgY = (sourcePos.y + targetPos.y) / 2;
    const detourY = Math.abs(avgY - topY) <= Math.abs(botY - avgY) ? topY : botY;
    const outX = sourcePos.x + 22;
    const inX = targetPos.x - 22;
    const points: Point[] = [
      sourcePos,
      { x: outX, y: sourcePos.y },
      { x: outX, y: detourY },
      { x: inX, y: detourY },
      { x: inX, y: targetPos.y },
      targetPos,
    ];
    return { points, labelPos: { x: (outX + inX) / 2, y: detourY } };
  }

  const leftX = Math.min(...blocking.map((r) => r.x)) - lanePad;
  const rightX = Math.max(...blocking.map((r) => r.x + r.width)) + lanePad;
  const avgX = (sourcePos.x + targetPos.x) / 2;
  const detourX = Math.abs(avgX - leftX) <= Math.abs(rightX - avgX) ? leftX : rightX;
  const outY = sourcePos.y + 22;
  const inY = targetPos.y - 22;
  const points: Point[] = [
    sourcePos,
    { x: sourcePos.x, y: outY },
    { x: detourX, y: outY },
    { x: detourX, y: inY },
    { x: targetPos.x, y: inY },
    targetPos,
  ];
  return { points, labelPos: { x: detourX, y: (outY + inY) / 2 } };
}

/** 将折线首末点吸附到真实 Handle 圆心，并保持首末正交段对齐。 */
export function snapOrthogonalRouteEndpoints(
  rawPoints: Point[],
  sourcePos: Point,
  targetPos: Point,
  direction: LayoutDirection
): Point[] {
  const pts = rawPoints.map((p) => ({ x: p.x, y: p.y }));
  if (pts.length === 0) return [sourcePos, targetPos];
  if (pts.length === 1) return [sourcePos, targetPos];
  if (pts.length === 2) {
    if (direction === "LR") {
      if (Math.abs(sourcePos.y - targetPos.y) <= 3) {
        return [sourcePos, targetPos];
      }
      const midX = Math.round((sourcePos.x + targetPos.x) / 2);
      return [
        sourcePos,
        { x: midX, y: sourcePos.y },
        { x: midX, y: targetPos.y },
        targetPos,
      ];
    }
    if (Math.abs(sourcePos.x - targetPos.x) <= 3) {
      return [sourcePos, targetPos];
    }
    const midY = Math.round((sourcePos.y + targetPos.y) / 2);
    return [
      sourcePos,
      { x: sourcePos.x, y: midY },
      { x: targetPos.x, y: midY },
      targetPos,
    ];
  }

  const origFirst = pts[0];
  const origSecond = pts[1];
  const firstIsVertical = Math.abs(origFirst.x - origSecond.x) <= Math.abs(origFirst.y - origSecond.y);
  pts[0] = { x: sourcePos.x, y: sourcePos.y };
  if (direction === "TB" ? firstIsVertical : !firstIsVertical) {
    if (direction === "TB") {
      pts[1] = { x: sourcePos.x, y: origSecond.y };
    } else {
      pts[1] = { x: origSecond.x, y: sourcePos.y };
    }
  } else {
    if (direction === "TB") {
      pts.splice(1, 0, { x: sourcePos.x, y: origFirst.y });
    } else {
      pts.splice(1, 0, { x: origFirst.x, y: sourcePos.y });
    }
  }

  const lastIdx = pts.length - 1;
  const origLast = pts[lastIdx];
  const origPrev = pts[lastIdx - 1];
  const lastIsVertical = Math.abs(origLast.x - origPrev.x) <= Math.abs(origLast.y - origPrev.y);
  pts[lastIdx] = { x: targetPos.x, y: targetPos.y };
  if (direction === "TB" ? lastIsVertical : !lastIsVertical) {
    if (direction === "TB") {
      pts[lastIdx - 1] = { x: targetPos.x, y: origPrev.y };
    } else {
      pts[lastIdx - 1] = { x: origPrev.x, y: targetPos.y };
    }
  } else {
    if (direction === "TB") {
      pts.splice(lastIdx, 0, { x: targetPos.x, y: origLast.y });
    } else {
      pts.splice(lastIdx, 0, { x: origLast.x, y: targetPos.y });
    }
  }

  return dedupeAndSimplify(pts);
}

/** 贪心检测并错开相互重叠或压盖节点矩形的边标签胶囊。 */
export function resolveEdgeLabelPositions(
  labels: EdgeLabelBox[],
  obstacles: NodeRect[] = []
): Record<string, Point> {
  const placed: Array<{ x: number; y: number; w: number; h: number }> = [];
  const result: Record<string, Point> = {};

  const overlapsBox = (
    a: { x: number; y: number; w: number; h: number },
    b: { x: number; y: number; w: number; h: number }
  ): boolean =>
    Math.abs(a.x - b.x) < (a.w + b.w) / 2 + 6 &&
    Math.abs(a.y - b.y) < (a.h + b.h) / 2 + 4;

  const hitsObstacle = (box: { x: number; y: number; w: number; h: number }): boolean => {
    const pad = 6;
    const bx1 = box.x - box.w / 2;
    const by1 = box.y - box.h / 2;
    const bx2 = box.x + box.w / 2;
    const by2 = box.y + box.h / 2;
    return obstacles.some(
      (r) =>
        bx1 < r.x + r.width + pad &&
        bx2 > r.x - pad &&
        by1 < r.y + r.height + pad &&
        by2 > r.y - pad
    );
  };

  const sorted = [...labels].sort((a, b) => a.y - b.y || a.x - b.x || a.id.localeCompare(b.id));
  for (const lb of sorted) {
    const w = Math.max(44, lb.text.length * 11 + 18);
    const h = 22;
    let bestX = lb.x;
    let bestY = lb.y;
    let found = false;

    const initialBox = { x: lb.x, y: lb.y, w, h };
    if (!placed.some((p) => overlapsBox(initialBox, p)) && !hitsObstacle(initialBox)) {
      placed.push(initialBox);
      result[lb.id] = { x: Math.round(lb.x), y: Math.round(lb.y) };
      continue;
    }

    // 计算相对命中节点外边缘的最小退出候选点（优先小幅避让，避免标签飞离所属连线）
    const pad = 6;
    const edgeCandidates: Point[] = [];
    for (const r of obstacles) {
      const hit =
        lb.x - w / 2 < r.x + r.width + pad &&
        lb.x + w / 2 > r.x - pad &&
        lb.y - h / 2 < r.y + r.height + pad &&
        lb.y + h / 2 > r.y - pad;
      if (!hit) continue;
      edgeCandidates.push(
        { x: r.x - pad - w / 2, y: lb.y },
        { x: r.x + r.width + pad + w / 2, y: lb.y },
        { x: lb.x, y: r.y - pad - h / 2 },
        { x: lb.x, y: r.y + r.height + pad + h / 2 }
      );
    }
    const localCandidates: Point[] = [
      { x: lb.x, y: lb.y + 24 },
      { x: lb.x, y: lb.y - 24 },
      { x: lb.x, y: lb.y + 48 },
      { x: lb.x, y: lb.y - 48 },
      ...edgeCandidates,
    ]
      .filter((pt) => Math.hypot(pt.x - lb.x, pt.y - lb.y) <= 96)
      .sort(
        (a, b) =>
          Math.hypot(a.x - lb.x, a.y - lb.y) - Math.hypot(b.x - lb.x, b.y - lb.y)
      );

    for (const pt of localCandidates) {
      const cand = { x: pt.x, y: pt.y, w, h };
      if (!placed.some((p) => overlapsBox(cand, p)) && !hitsObstacle(cand)) {
        bestX = cand.x;
        bestY = cand.y;
        placed.push(cand);
        found = true;
        break;
      }
    }

    if (!found) {
      // 兜底至少避开其他已放置标签
      for (let attempt = 0; attempt < 8; attempt++) {
        const step = Math.ceil((attempt + 1) / 2) * 26;
        const sign = attempt % 2 === 0 ? 1 : -1;
        const cand = { x: lb.x, y: lb.y + sign * step, w, h };
        if (!placed.some((p) => overlapsBox(cand, p))) {
          bestX = cand.x;
          bestY = cand.y;
          placed.push(cand);
          break;
        }
        if (attempt === 7) {
          placed.push(cand);
        }
      }
    }
    result[lb.id] = { x: Math.round(bestX), y: Math.round(bestY) };
  }
  return result;
}

/** 计算悬停/选中焦点集合（节点取 1 跳直连上下游，边取两端节点）。 */
export function computeFocusSets(
  nodeIds: string[],
  edges: Array<{ id: string; source: string; target: string }>,
  focus: { nodeId?: string | null; edgeId?: string | null }
): { activeNodes: Set<string>; activeEdges: Set<string>; hasFocus: boolean } {
  const activeNodes = new Set<string>();
  const activeEdges = new Set<string>();
  const validNodeSet = new Set(nodeIds);

  if (focus.edgeId) {
    const targetEdge = edges.find((e) => e.id === focus.edgeId);
    if (targetEdge) {
      activeEdges.add(targetEdge.id);
      if (validNodeSet.has(targetEdge.source)) activeNodes.add(targetEdge.source);
      if (validNodeSet.has(targetEdge.target)) activeNodes.add(targetEdge.target);
      return { activeNodes, activeEdges, hasFocus: true };
    }
  }

  if (focus.nodeId && validNodeSet.has(focus.nodeId)) {
    activeNodes.add(focus.nodeId);
    for (const e of edges) {
      if (e.source === focus.nodeId || e.target === focus.nodeId) {
        activeEdges.add(e.id);
        if (validNodeSet.has(e.source)) activeNodes.add(e.source);
        if (validNodeSet.has(e.target)) activeNodes.add(e.target);
      }
    }
    return { activeNodes, activeEdges, hasFocus: true };
  }

  return { activeNodes, activeEdges, hasFocus: false };
}

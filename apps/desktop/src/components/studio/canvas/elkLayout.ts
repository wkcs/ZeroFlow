import type { ElkExtendedEdge, ElkNode, ElkPort } from "elkjs/lib/elk-api";
import {
  estimateStudioNodeSize,
  type LayoutEdgeInput,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../studioLayout";
import { midpointOfPolyline } from "./edgeRouter";
import type { EdgeRoute, LayoutDirection, NodeRect, Point } from "./types";

/** ELK 自动布局配置选项。 */
export interface ElkLayoutOptions {
  direction?: LayoutDirection;
  measuredSizes?: Record<string, NodeDimensions>;
  cardWidth?: number;
  cardHeight?: number;
  controlSize?: NodeDimensions;
  nodeSpacing?: number;
  layerSpacing?: number;
}

/** Studio 画布布局计算结果，包含节点位置与边折线路由。 */
export interface StudioLayoutResult {
  positions: Record<string, Point>;
  edgeRoutes: Record<string, EdgeRoute>;
  direction: LayoutDirection;
}

interface ElkInstanceLike {
  layout: (graph: ElkNode) => Promise<ElkNode>;
}

let elkPromise: Promise<ElkInstanceLike> | null = null;

/** 懒加载并缓存 ELK 布局实例，加载失败时允许后续重试。 */
async function getElkInstance(): Promise<ElkInstanceLike> {
  if (!elkPromise) {
    elkPromise = import("elkjs/lib/elk.bundled.js")
      .then((mod) => {
        const ELK = (mod as unknown as { default: new () => ElkInstanceLike }).default ?? mod;
        return new (ELK as new () => ElkInstanceLike)();
      })
      .catch((err) => {
        elkPromise = null;
        throw err;
      });
  }
  return elkPromise;
}

function portIdFor(nodeId: string, kind: "in" | "out", handleId: string): string {
  return `${nodeId}::${kind}::${handleId}`;
}

/** 为边折线挑选离所有节点最远的线段中点作为标签默认落点。 */
function pickLabelPoint(points: Point[], nodeRects: NodeRect[]): Point {
  if (points.length <= 2) {
    const mid = midpointOfPolyline(points);
    return { x: Math.round(mid.x), y: Math.round(mid.y) };
  }
  let best: Point = midpointOfPolyline(points);
  let bestScore = -Infinity;
  for (let i = 0; i < points.length - 1; i++) {
    const a = points[i];
    const b = points[i + 1];
    const len = Math.hypot(b.x - a.x, b.y - a.y);
    if (len < 16) continue;
    const mx = (a.x + b.x) / 2;
    const my = (a.y + b.y) / 2;
    let minDist = Infinity;
    for (const r of nodeRects) {
      const dx = Math.max(r.x - mx, 0, mx - (r.x + r.width));
      const dy = Math.max(r.y - my, 0, my - (r.y + r.height));
      const d = Math.hypot(dx, dy);
      if (d < minDist) minDist = d;
    }
    const score = Math.min(minDist, 60) * 3 + Math.min(len, 180);
    if (score > bestScore) {
      bestScore = score;
      best = { x: mx, y: my };
    }
  }
  return { x: Math.round(best.x), y: Math.round(best.y) };
}

/** 使用 ELK 分层正交算法计算节点坐标与避障折线路由（TB / LR 双方向）。 */
export async function computeElkLayout(
  nodes: LayoutNodeInput[],
  edges: LayoutEdgeInput[],
  options: ElkLayoutOptions = {}
): Promise<StudioLayoutResult> {
  const direction: LayoutDirection = options.direction ?? "TB";
  if (nodes.length === 0) {
    return { positions: {}, edgeRoutes: {}, direction };
  }

  const elk = await getElkInstance();
  const nodeMap = new Map(nodes.map((n) => [n.id, n]));
  const nodeSpacing = options.nodeSpacing ?? 64;
  const layerSpacing = options.layerSpacing ?? 88;

  const sizeOf = (n: LayoutNodeInput): NodeDimensions => {
    const measured = options.measuredSizes?.[n.id];
    if (measured && measured.width > 10 && measured.height > 10) {
      return { width: Math.ceil(measured.width), height: Math.ceil(measured.height) };
    }
    return estimateStudioNodeSize(n, {
      cardWidth: options.cardWidth,
      cardHeight: options.cardHeight,
      controlSize: options.controlSize,
      direction,
    });
  };

  const inSide = direction === "LR" ? "WEST" : "NORTH";
  const outSide = direction === "LR" ? "EAST" : "SOUTH";

  // 使用 FIXED_POS + 零尺寸锚点精确匹配 StudioFlowNode 的 Flex 等分 Handle 坐标，
  // 避免 ELK SOUTH 侧默认的顺时针（右→左）端口编号导致多出口连线交叉反转与悬空 10px
  const elkNodes: ElkNode[] = nodes.map((n) => {
    const size = sizeOf(n);
    const isControl = n.kind === "start" || n.kind === "end";
    const ports: ElkPort[] = [];
    if (n.kind !== "start") {
      ports.push({
        id: portIdFor(n.id, "in", "in"),
        x: direction === "LR" ? 0 : Math.round(size.width / 2),
        y: direction === "LR" ? Math.round(size.height / 2) : 0,
        width: 0,
        height: 0,
        layoutOptions: {
          "elk.port.side": inSide,
        },
      });
    }
    if (n.kind !== "end") {
      const outs =
        n.outputs && n.outputs.length > 0
          ? n.outputs
          : [{ id: "next", kind: "next" as const, label: "下一步" }];
      const portPad = isControl ? 0 : 6;
      outs.forEach((p, idx) => {
        if (direction === "LR") {
          const span = Math.max(1, size.height - portPad * 2);
          const py = isControl
            ? size.height / 2
            : portPad + ((idx + 0.5) * span) / outs.length;
          ports.push({
            id: portIdFor(n.id, "out", p.id),
            x: size.width,
            y: Math.round(py),
            width: 0,
            height: 0,
            layoutOptions: {
              "elk.port.side": outSide,
            },
          });
        } else {
          const span = Math.max(1, size.width - portPad * 2);
          const px = isControl
            ? size.width / 2
            : portPad + ((idx + 0.5) * span) / outs.length;
          ports.push({
            id: portIdFor(n.id, "out", p.id),
            x: Math.round(px),
            y: size.height,
            width: 0,
            height: 0,
            layoutOptions: {
              "elk.port.side": outSide,
            },
          });
        }
      });
    }

    const layoutOptions: Record<string, string> = {
      "elk.portConstraints": "FIXED_POS",
    };
    if (n.kind === "start") {
      layoutOptions["elk.layered.layering.layerConstraint"] = "FIRST";
    } else if (n.kind === "end") {
      layoutOptions["elk.layered.layering.layerConstraint"] = "LAST";
    }

    return {
      id: n.id,
      width: size.width,
      height: size.height,
      ports,
      layoutOptions,
    };
  });

  const elkEdges: ElkExtendedEdge[] = edges
    .filter((e) => {
      const src = nodeMap.get(e.source);
      const tgt = nodeMap.get(e.target);
      return Boolean(src && tgt && src.kind !== "end" && tgt.kind !== "start");
    })
    .map((e) => {
      const src = nodeMap.get(e.source)!;
      const outId = e.source_output || "next";
      const validOut = src.outputs.some((p) => p.id === outId)
        ? outId
        : src.outputs[0]?.id ?? "next";
      return {
        id: e.id,
        sources: [portIdFor(e.source, "out", validOut)],
        targets: [portIdFor(e.target, "in", "in")],
      };
    });

  const graph: ElkNode = {
    id: "root",
    layoutOptions: {
      "elk.algorithm": "layered",
      "elk.direction": direction === "LR" ? "RIGHT" : "DOWN",
      "elk.edgeRouting": "ORTHOGONAL",
      "elk.layered.nodePlacement.strategy": "NETWORK_SIMPLEX",
      "elk.layered.crossingMinimization.strategy": "LAYER_SWEEP",
      "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
      "elk.layered.thoroughness": "7",
      "elk.layered.feedbackEdges": "true",
      "elk.layered.mergeEdges": "false",
      "elk.spacing.nodeNode": String(nodeSpacing),
      "elk.layered.spacing.nodeNodeBetweenLayers": String(layerSpacing),
      "elk.spacing.edgeEdge": "22",
      "elk.spacing.edgeNode": "36",
      "elk.layered.spacing.edgeEdgeBetweenLayers": "22",
      "elk.layered.spacing.edgeNodeBetweenLayers": "36",
      "elk.spacing.portPort": "18",
      "elk.padding": "[top=24,left=24,bottom=24,right=24]",
    },
    children: elkNodes,
    edges: elkEdges,
  };

  const laidOut = await elk.layout(graph);

  const positions: Record<string, Point> = {};
  const nodeRects: NodeRect[] = [];
  for (const child of laidOut.children ?? []) {
    const pos = {
      x: Math.round(child.x ?? 0),
      y: Math.round(child.y ?? 0),
    };
    positions[child.id] = pos;
    nodeRects.push({
      id: child.id,
      x: pos.x,
      y: pos.y,
      width: child.width ?? 228,
      height: child.height ?? 134,
    });
  }

  const edgeById = new Map(edges.map((e) => [e.id, e]));
  const edgeRoutes: Record<string, EdgeRoute> = {};
  for (const edge of laidOut.edges ?? []) {
    const origEdge = edgeById.get(edge.id);
    // 自环边交由 StudioFlowEdge 专用外绕回路绘制，避免 ELK 自环紧贴卡片压住标题
    if (origEdge && origEdge.source === origEdge.target) continue;
    const ext = edge as ElkExtendedEdge;
    const sec = ext.sections?.[0];
    if (!sec) continue;
    const pts: Point[] = [
      { x: Math.round(sec.startPoint.x), y: Math.round(sec.startPoint.y) },
      ...(sec.bendPoints ?? []).map((bp) => ({
        x: Math.round(bp.x),
        y: Math.round(bp.y),
      })),
      { x: Math.round(sec.endPoint.x), y: Math.round(sec.endPoint.y) },
    ];
    if (pts.length >= 2) {
      edgeRoutes[edge.id] = {
        points: pts,
        labelPos: pickLabelPoint(pts, nodeRects),
      };
    }
  }

  return { positions, edgeRoutes, direction };
}

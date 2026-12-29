import type { ElkExtendedEdge, ElkNode, ElkPort } from "elkjs/lib/elk-api";
import {
  estimateStudioNodeSize,
  type LayoutEdgeInput,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../studioLayout";
import { midpointOfPolyline } from "./edgeRouter";
import type { EdgeRoute, LayoutDirection, Point } from "./types";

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

/** 懒加载并缓存 ELK 布局实例，避免重复初始化开销。 */
async function getElkInstance(): Promise<ElkInstanceLike> {
  if (!elkPromise) {
    elkPromise = import("elkjs/lib/elk.bundled.js").then((mod) => {
      const ELK = (mod as unknown as { default: new () => ElkInstanceLike }).default ?? mod;
      return new (ELK as new () => ElkInstanceLike)();
    });
  }
  return elkPromise;
}

function portIdFor(nodeId: string, kind: "in" | "out", handleId: string): string {
  return `${nodeId}::${kind}::${handleId}`;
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
  const nodeSpacing = options.nodeSpacing ?? 56;
  const layerSpacing = options.layerSpacing ?? 76;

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

  const elkNodes: ElkNode[] = nodes.map((n) => {
    const size = sizeOf(n);
    const ports: ElkPort[] = [];
    if (n.kind !== "start") {
      ports.push({
        id: portIdFor(n.id, "in", "in"),
        width: 10,
        height: 10,
        layoutOptions: {
          "elk.port.side": inSide,
          "elk.port.index": "0",
        },
      });
    }
    if (n.kind !== "end") {
      const outs =
        n.outputs && n.outputs.length > 0
          ? n.outputs
          : [{ id: "next", kind: "next" as const, label: "下一步" }];
      outs.forEach((p, idx) => {
        ports.push({
          id: portIdFor(n.id, "out", p.id),
          width: 10,
          height: 10,
          layoutOptions: {
            "elk.port.side": outSide,
            "elk.port.index": String(idx),
          },
        });
      });
    }

    const layoutOptions: Record<string, string> = {
      "elk.portConstraints": "FIXED_ORDER",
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
      "elk.spacing.edgeEdge": "18",
      "elk.spacing.edgeNode": "28",
      "elk.layered.spacing.edgeEdgeBetweenLayers": "18",
      "elk.layered.spacing.edgeNodeBetweenLayers": "28",
      "elk.spacing.portPort": "16",
      "elk.padding": "[top=24,left=24,bottom=24,right=24]",
    },
    children: elkNodes,
    edges: elkEdges,
  };

  const laidOut = await elk.layout(graph);

  const positions: Record<string, Point> = {};
  for (const child of laidOut.children ?? []) {
    positions[child.id] = {
      x: Math.round(child.x ?? 0),
      y: Math.round(child.y ?? 0),
    };
  }

  const edgeRoutes: Record<string, EdgeRoute> = {};
  for (const edge of laidOut.edges ?? []) {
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
        labelPos: midpointOfPolyline(pts),
      };
    }
  }

  return { positions, edgeRoutes, direction };
}

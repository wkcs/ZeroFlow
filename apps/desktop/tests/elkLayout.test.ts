import { describe, expect, test } from "bun:test";
import { computeElkLayout } from "../src/components/studio/canvas/elkLayout";
import {
  estimateStudioNodeSize,
  type LayoutEdgeInput,
  type LayoutNodeInput,
} from "../src/components/studio/studioLayout";
import type { NodeRect, Point } from "../src/components/studio/canvas/types";

const COMPLEX_NODES: LayoutNodeInput[] = [
  { id: "start", order: 0, kind: "start", outputs: [{ id: "next", label: "开始", kind: "next" }] },
  {
    id: "intake",
    order: 1,
    kind: "task",
    outputs: [
      { id: "feature", label: "特性开发", kind: "branch" },
      { id: "bugfix", label: "缺陷调试", kind: "branch" },
      { id: "quick", label: "小改动", kind: "branch" },
      { id: "error", label: "阻塞", kind: "error" },
    ],
  },
  {
    id: "brainstorm",
    order: 2,
    kind: "task",
    outputs: [
      { id: "next", label: "下一步", kind: "next" },
      { id: "error", label: "阻塞", kind: "error" },
    ],
  },
  {
    id: "write-plan",
    order: 3,
    kind: "task",
    outputs: [
      { id: "next", label: "下一步", kind: "next" },
      { id: "error", label: "退回", kind: "error" },
    ],
  },
  {
    id: "wave-execute",
    order: 4,
    kind: "workflow",
    dynamic: true,
    outputs: [
      { id: "next", label: "下一步", kind: "next" },
      { id: "error", label: "退回", kind: "error" },
    ],
  },
  {
    id: "debug-diagnose",
    order: 5,
    kind: "task",
    outputs: [{ id: "next", label: "下一步", kind: "next" }],
  },
  {
    id: "bugfix-cycle",
    order: 6,
    kind: "task",
    outputs: [
      { id: "next", label: "下一步", kind: "next" },
      { id: "error", label: "重查", kind: "error" },
    ],
  },
  {
    id: "quick-execute",
    order: 7,
    kind: "task",
    outputs: [
      { id: "next", label: "下一步", kind: "next" },
      { id: "error", label: "升级", kind: "error" },
    ],
  },
  {
    id: "verify-and-finish",
    order: 8,
    kind: "task",
    outputs: [{ id: "next", label: "下一步", kind: "next" }],
  },
  { id: "end", order: 9, kind: "end", outputs: [] },
];

const COMPLEX_EDGES: LayoutEdgeInput[] = [
  { id: "e1", source: "start", source_output: "next", target: "intake" },
  { id: "e2", source: "intake", source_output: "feature", target: "brainstorm" },
  { id: "e3", source: "intake", source_output: "bugfix", target: "debug-diagnose" },
  { id: "e4", source: "intake", source_output: "quick", target: "quick-execute" },
  { id: "e5", source: "brainstorm", source_output: "next", target: "write-plan" },
  { id: "e6", source: "brainstorm", source_output: "error", target: "brainstorm" },
  { id: "e7", source: "write-plan", source_output: "next", target: "wave-execute" },
  { id: "e8", source: "write-plan", source_output: "error", target: "brainstorm" },
  { id: "e9", source: "wave-execute", source_output: "next", target: "verify-and-finish" },
  { id: "e10", source: "wave-execute", source_output: "error", target: "write-plan" },
  { id: "e11", source: "debug-diagnose", source_output: "next", target: "bugfix-cycle" },
  { id: "e12", source: "bugfix-cycle", source_output: "next", target: "verify-and-finish" },
  { id: "e13", source: "bugfix-cycle", source_output: "error", target: "debug-diagnose" },
  { id: "e14", source: "quick-execute", source_output: "next", target: "verify-and-finish" },
  { id: "e15", source: "quick-execute", source_output: "error", target: "brainstorm" },
  { id: "e16", source: "verify-and-finish", source_output: "next", target: "end" },
];

function rectsOverlap(a: NodeRect, b: NodeRect): boolean {
  return (
    a.x < b.x + b.width &&
    a.x + a.width > b.x &&
    a.y < b.y + b.height &&
    a.y + a.height > b.y
  );
}

function assertOrthogonalPoints(points: Point[]): void {
  expect(points.length).toBeGreaterThanOrEqual(2);
  for (let i = 0; i < points.length - 1; i++) {
    const a = points[i];
    const b = points[i + 1];
    const isHorizontal = Math.abs(a.y - b.y) <= 1;
    const isVertical = Math.abs(a.x - b.x) <= 1;
    expect(isHorizontal || isVertical).toBe(true);
  }
}

describe("computeElkLayout", () => {
  test("TB 方向下复杂图无节点重叠且所有边返回正交路径", async () => {
    const measured: Record<string, { width: number; height: number }> = {
      start: { width: 88, height: 34 },
      end: { width: 88, height: 34 },
      intake: { width: 388, height: 140 },
    };
    const res = await computeElkLayout(COMPLEX_NODES, COMPLEX_EDGES, {
      direction: "TB",
      measuredSizes: measured,
    });
    expect(res.direction).toBe("TB");
    const rects: NodeRect[] = COMPLEX_NODES.map((n) => {
      const est = estimateStudioNodeSize(n, { direction: "TB" });
      return {
        id: n.id,
        x: res.positions[n.id].x,
        y: res.positions[n.id].y,
        width: measured[n.id]?.width ?? est.width,
        height: measured[n.id]?.height ?? est.height,
      };
    });
    for (let i = 0; i < rects.length; i++) {
      for (let j = i + 1; j < rects.length; j++) {
        expect(rectsOverlap(rects[i], rects[j])).toBe(false);
      }
    }
    expect(res.positions.start.y).toBeLessThan(res.positions.intake.y);
    expect(res.positions["verify-and-finish"].y).toBeLessThan(res.positions.end.y);
    for (const e of COMPLEX_EDGES) {
      if (e.source === e.target) {
        expect(res.edgeRoutes[e.id]).toBeUndefined();
        continue;
      }
      const route = res.edgeRoutes[e.id];
      expect(route).toBeDefined();
      assertOrthogonalPoints(route.points);
    }
  });

  test("LR 方向下复杂图无节点重叠且从左到右排布", async () => {
    const res = await computeElkLayout(COMPLEX_NODES, COMPLEX_EDGES, {
      direction: "LR",
    });
    expect(res.direction).toBe("LR");
    const rects: NodeRect[] = COMPLEX_NODES.map((n) => {
      const est = estimateStudioNodeSize(n, { direction: "LR" });
      return {
        id: n.id,
        x: res.positions[n.id].x,
        y: res.positions[n.id].y,
        width: est.width,
        height: est.height,
      };
    });
    for (let i = 0; i < rects.length; i++) {
      for (let j = i + 1; j < rects.length; j++) {
        expect(rectsOverlap(rects[i], rects[j])).toBe(false);
      }
    }
    expect(res.positions.start.x).toBeLessThan(res.positions.intake.x);
    expect(res.positions["verify-and-finish"].x).toBeLessThan(res.positions.end.x);
    for (const e of COMPLEX_EDGES) {
      if (e.source === e.target) {
        expect(res.edgeRoutes[e.id]).toBeUndefined();
        continue;
      }
      const route = res.edgeRoutes[e.id];
      expect(route).toBeDefined();
      assertOrthogonalPoints(route.points);
    }
  });

  test("空节点集合直接返回空结果", async () => {
    const res = await computeElkLayout([], [], { direction: "TB" });
    expect(res).toEqual({ positions: {}, edgeRoutes: {}, direction: "TB" });
  });

  test("TB 模式下多出口节点从左到右严格正序且零悬空", async () => {
    const measured: Record<string, { width: number; height: number }> = {
      start: { width: 88, height: 34 },
      end: { width: 88, height: 34 },
      intake: { width: 388, height: 140 },
    };
    const res = await computeElkLayout(COMPLEX_NODES, COMPLEX_EDGES, {
      direction: "TB",
      measuredSizes: measured,
    });
    const intakeBottom = res.positions.intake.y + 140;
    const featureStart = res.edgeRoutes.e2.points[0];
    const bugfixStart = res.edgeRoutes.e3.points[0];
    const quickStart = res.edgeRoutes.e4.points[0];

    // 出口顺序 feature -> bugfix -> quick 必须严格从左到右递增
    expect(featureStart.x).toBeLessThan(bugfixStart.x);
    expect(bugfixStart.x).toBeLessThan(quickStart.x);
    // 起点 y 必须精准贴合节点底边（零悬空）
    expect(featureStart.y).toBe(intakeBottom);
    expect(bugfixStart.y).toBe(intakeBottom);
    expect(quickStart.y).toBe(intakeBottom);
    // 自环边不写入预计算 routePoints，交由专用外绕回路绘制
    expect(res.edgeRoutes.e6).toBeUndefined();
  });
});

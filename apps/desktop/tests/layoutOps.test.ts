import { describe, expect, test } from "bun:test";
import {
  alignNodeRects,
  cloneNodeSelection,
  distributeNodeRects,
  findOpenNodePosition,
  pushDownstreamPositions,
} from "../src/components/studio/canvas/layoutOps";
import type { NodeRect } from "../src/components/studio/canvas/types";
import type { StudioEdgeData, StudioNodeData } from "../src/components/studio/studioModel";

describe("layoutOps", () => {
  const rects: NodeRect[] = [
    { id: "a", x: 100, y: 100, width: 100, height: 60 },
    { id: "b", x: 300, y: 140, width: 140, height: 80 },
    { id: "c", x: 500, y: 200, width: 100, height: 60 },
  ];

  test("左对齐、右对齐、顶对齐、底对齐与居中对齐", () => {
    const left = alignNodeRects(rects, "left");
    expect(left.a.x).toBe(100);
    expect(left.b.x).toBe(100);
    expect(left.c.x).toBe(100);

    const right = alignNodeRects(rects, "right");
    expect(right.a.x).toBe(500);
    expect(right.b.x).toBe(460);
    expect(right.c.x).toBe(500);

    const centerX = alignNodeRects(rects, "centerX");
    const centersX = rects.map((r) => centerX[r.id].x + r.width / 2);
    expect(Math.max(...centersX) - Math.min(...centersX)).toBeLessThanOrEqual(1);

    const top = alignNodeRects(rects, "top");
    expect(top.a.y).toBe(100);
    expect(top.b.y).toBe(100);
    expect(top.c.y).toBe(100);

    const bottom = alignNodeRects(rects, "bottom");
    expect(bottom.a.y).toBe(200);
    expect(bottom.b.y).toBe(180);
    expect(bottom.c.y).toBe(200);

    const midY = alignNodeRects(rects, "centerY");
    const centersY = rects.map((r) => midY[r.id].y + r.height / 2);
    expect(Math.max(...centersY) - Math.min(...centersY)).toBeLessThanOrEqual(1);

    expect(alignNodeRects(rects.slice(0, 1), "left")).toEqual({});
  });

  test("水平与垂直等距分布保持首尾不变", () => {
    const horiz = distributeNodeRects(rects, "horizontal");
    expect(horiz.a.x).toBe(100);
    expect(horiz.c.x).toBe(500);
    const gap1 = horiz.b.x - (horiz.a.x + 100);
    const gap2 = horiz.c.x - (horiz.b.x + 140);
    expect(Math.abs(gap1 - gap2)).toBeLessThanOrEqual(1);

    const vert = distributeNodeRects(rects, "vertical");
    expect(vert.a.y).toBe(100);
    expect(vert.c.y).toBe(200);
    const vGap1 = vert.b.y - (vert.a.y + 60);
    const vGap2 = vert.c.y - (vert.b.y + 80);
    expect(Math.abs(vGap1 - vGap2)).toBeLessThanOrEqual(1);

    expect(distributeNodeRects(rects.slice(0, 2), "horizontal")).toEqual({});
  });

  test("pushDownstreamPositions 将重叠的下游节点整体沿 TB 或 LR 推开", () => {
    const pushedTb = pushDownstreamPositions({
      insertedRect: { id: "new", x: 100, y: 140, width: 220, height: 120 },
      downstreamIds: ["b", "c"],
      positions: { b: { x: 100, y: 160 }, c: { x: 100, y: 340 } },
      sizes: { b: { width: 220, height: 120 }, c: { width: 220, height: 120 } },
      direction: "TB",
      gap: 56,
    });
    expect(pushedTb.b.y).toBeGreaterThanOrEqual(140 + 120 + 56);
    expect(pushedTb.c.y - pushedTb.b.y).toBe(180);

    const pushedLr = pushDownstreamPositions({
      insertedRect: { id: "new", x: 140, y: 100, width: 220, height: 120 },
      downstreamIds: ["b", "c"],
      positions: { b: { x: 200, y: 100 }, c: { x: 480, y: 100 } },
      sizes: { b: { width: 220, height: 120 }, c: { width: 220, height: 120 } },
      direction: "LR",
      gap: 56,
    });
    expect(pushedLr.b.x).toBeGreaterThanOrEqual(140 + 220 + 56);
    expect(pushedLr.c.x - pushedLr.b.x).toBe(280);
  });

  test("findOpenNodePosition 避开已被占用的视口中心位置", () => {
    const pos = findOpenNodePosition(
      { x: 100, y: 100 },
      { width: 220, height: 120 },
      [{ id: "occ", x: 100, y: 100, width: 220, height: 120 }]
    );
    expect(pos.x !== 100 || pos.y !== 100).toBe(true);
  });

  test("cloneNodeSelection 过滤起止控制节点、去重 ID、重写内部边引用并偏移坐标", () => {
    const nodes: StudioNodeData[] = [
      { id: "start", order: 0, name: "开始", kind: "start" },
      { id: "plan", order: 1, name: "制定计划", kind: "task", outputs: [{ id: "next", kind: "next", label: "下一步" }] },
      { id: "plan-copy", order: 2, name: "制定计划副本", kind: "task" },
      { id: "exec", order: 3, name: "执行任务", kind: "task", depends_on: ["plan"] },
      { id: "outside", order: 4, name: "未选中节点", kind: "task" },
      { id: "end", order: 5, name: "结束", kind: "end" },
    ];
    const edges: StudioEdgeData[] = [
      { id: "e-start-plan", source: "start", source_output: "next", target: "plan" },
      { id: "e-plan-exec", source: "plan", source_output: "next", target: "exec", label: "通过" },
      { id: "e-exec-outside", source: "exec", source_output: "next", target: "outside" },
    ];
    const positions = {
      start: { x: 100, y: 20 },
      plan: { x: 100, y: 120 },
      exec: { x: 100, y: 300 },
      outside: { x: 400, y: 300 },
    };

    const cloned = cloneNodeSelection({
      selectedIds: ["start", "plan", "exec", "end"],
      nodes,
      edges,
      positions,
      offset: { x: 32, y: 32 },
    });

    // 控制节点 start / end 被过滤
    expect(cloned.nodes).toHaveLength(2);
    expect(cloned.idMap.start).toBeUndefined();
    expect(cloned.idMap.end).toBeUndefined();

    // plan-copy 已存在，因此应避开冲突生成新 ID
    const newPlanId = cloned.idMap.plan;
    const newExecId = cloned.idMap.exec;
    expect(newPlanId).toBe("plan-copy-2");
    expect(newExecId).toBe("exec-copy");
    expect(new Set([newPlanId, newExecId]).size).toBe(2);

    // 仅克隆选中节点之间的内部边，并重写 source / target
    expect(cloned.edges).toHaveLength(1);
    expect(cloned.edges[0].source).toBe(newPlanId);
    expect(cloned.edges[0].target).toBe(newExecId);
    expect(cloned.edges[0].label).toBe("通过");
    expect(cloned.edges[0].id).not.toBe("e-plan-exec");

    // depends_on 同步重写，坐标按偏移量平移
    const clonedExec = cloned.nodes.find((n) => n.id === newExecId);
    expect(clonedExec?.depends_on).toEqual([newPlanId]);
    expect(cloned.positions[newPlanId]).toEqual({ x: 132, y: 152 });
    expect(cloned.positions[newExecId]).toEqual({ x: 132, y: 332 });
  });
});

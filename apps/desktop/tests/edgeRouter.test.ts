import { describe, expect, test } from "bun:test";
import {
  resolveFlowEdgeMarkerId,
  resolveFlowEdgeMarkerToneFromColor,
} from "../src/components/studio/FlowEdgeMarkerDefs";
import { normalizeOutputKind } from "../src/components/studio/studioModel";
import { resolveTopoEdgePresentation } from "../src/components/flow/edgePresentation";
import type { EdgeRecord, NodeRecord } from "../src/types";
import {
  assignBackEdgeLanes,
  buildFallbackEdgeRoute,
  buildRoundedOrthogonalPath,
  buildSelfLoopRoute,
  buildSmoothBezierPath,
  computeFocusSets,
  midpointOfPolyline,
  resolveEdgeLabelPositions,
  sampleCubicBezierPoint,
  shouldUseSmoothBezier,
  snapOrthogonalRouteEndpoints,
} from "../src/components/studio/canvas/edgeRouter";
import type { NodeRect } from "../src/components/studio/canvas/types";

describe("edgeRouter", () => {
  test("buildRoundedOrthogonalPath 合并共线/零长度点并生成圆角 Q 指令", () => {
    const d = buildRoundedOrthogonalPath(
      [
        { x: 100, y: 0 },
        { x: 100, y: 0 },
        { x: 100, y: 60 },
        { x: 100, y: 120 },
        { x: 220, y: 120 },
        { x: 220, y: 200 },
      ],
      10
    );
    expect(d.startsWith("M 100 0")).toBe(true);
    expect(d.includes("Q ")).toBe(true);
    expect(d.endsWith("L 220 200")).toBe(true);
  });

  test("buildRoundedOrthogonalPath 正确处理空点集、单点与两点直线", () => {
    expect(buildRoundedOrthogonalPath([])).toBe("");
    expect(buildRoundedOrthogonalPath([{ x: 10, y: 20 }])).toBe("M 10 20");
    expect(
      buildRoundedOrthogonalPath([
        { x: 10, y: 20 },
        { x: 50, y: 20 },
        { x: 100, y: 20 },
      ])
    ).toBe("M 10 20 L 100 20");
  });

  test("自环路径在 TB/LR 下均绕出节点包围盒且多条自环递增偏移", () => {
    const rect: NodeRect = { id: "brainstorm", x: 100, y: 100, width: 228, height: 120 };
    const tb0 = buildSelfLoopRoute(
      rect,
      { x: 260, y: 220 },
      { x: 214, y: 100 },
      "TB",
      0
    );
    const tb1 = buildSelfLoopRoute(
      rect,
      { x: 280, y: 220 },
      { x: 214, y: 100 },
      "TB",
      1
    );
    const maxX0 = Math.max(...tb0.points.map((p) => p.x));
    const maxX1 = Math.max(...tb1.points.map((p) => p.x));
    expect(maxX0).toBeGreaterThan(rect.x + rect.width);
    expect(maxX1).toBeGreaterThan(maxX0);

    const lr0 = buildSelfLoopRoute(
      rect,
      { x: 328, y: 180 },
      { x: 100, y: 160 },
      "LR",
      0
    );
    const minY0 = Math.min(...lr0.points.map((p) => p.y));
    expect(minY0).toBeLessThan(rect.y);
  });

  test("多条回边获得互不相同的 laneIndex 且外侧通道严格分离", () => {
    const edges = [
      { id: "e1", source: "b", target: "a", sx: 200, sy: 300, tx: 200, ty: 100 },
      { id: "e2", source: "c", target: "a", sx: 200, sy: 480, tx: 200, ty: 100 },
      { id: "e3", source: "d", target: "b", sx: 200, sy: 660, tx: 200, ty: 300 },
    ];
    const lanes = assignBackEdgeLanes(edges, "TB");
    expect(new Set(Object.values(lanes)).size).toBe(3);

    const obstacles: NodeRect[] = [
      { id: "a", x: 100, y: 60, width: 228, height: 120 },
      { id: "b", x: 100, y: 260, width: 228, height: 120 },
      { id: "c", x: 100, y: 440, width: 228, height: 120 },
      { id: "d", x: 100, y: 620, width: 228, height: 120 },
    ];
    const xCoords = edges.map((e) => {
      const r = buildFallbackEdgeRoute({
        edgeId: e.id,
        source: e.source,
        target: e.target,
        sourcePos: { x: e.sx, y: e.sy },
        targetPos: { x: e.tx, y: e.ty },
        direction: "TB",
        obstacles,
        laneIndex: lanes[e.id],
      });
      return Math.max(...r.points.map((p) => p.x));
    });
    expect(new Set(xCoords).size).toBe(3);
  });

  test("前向避障路径绕开正中障碍节点包围盒（TB 与 LR）", () => {
    const mid: NodeRect = { id: "mid", x: 100, y: 200, width: 220, height: 120 };
    const route = buildFallbackEdgeRoute({
      edgeId: "skip",
      source: "top",
      target: "bot",
      sourcePos: { x: 210, y: 120 },
      targetPos: { x: 210, y: 420 },
      direction: "TB",
      obstacles: [
        { id: "top", x: 100, y: 0, width: 220, height: 120 },
        mid,
        { id: "bot", x: 100, y: 420, width: 220, height: 120 },
      ],
      laneIndex: 0,
    });
    // 检查中间垂直段均不在障碍 X 范围内
    for (let i = 0; i < route.points.length - 1; i++) {
      const a = route.points[i];
      const b = route.points[i + 1];
      if (Math.abs(a.x - b.x) < 1) {
        const minY = Math.min(a.y, b.y);
        const maxY = Math.max(a.y, b.y);
        const overlapsY = maxY > mid.y && minY < mid.y + mid.height;
        const overlapsX = a.x > mid.x && a.x < mid.x + mid.width;
        expect(overlapsX && overlapsY).toBe(false);
      }
    }

    const lrMid: NodeRect = { id: "mid", x: 200, y: 100, width: 200, height: 120 };
    const lrRoute = buildFallbackEdgeRoute({
      edgeId: "skip-lr",
      source: "left",
      target: "right",
      sourcePos: { x: 120, y: 160 },
      targetPos: { x: 480, y: 160 },
      direction: "LR",
      obstacles: [
        { id: "left", x: 0, y: 100, width: 120, height: 120 },
        lrMid,
        { id: "right", x: 480, y: 100, width: 120, height: 120 },
      ],
      laneIndex: 0,
    });
    for (let i = 0; i < lrRoute.points.length - 1; i++) {
      const a = lrRoute.points[i];
      const b = lrRoute.points[i + 1];
      if (Math.abs(a.y - b.y) < 1) {
        const minX = Math.min(a.x, b.x);
        const maxX = Math.max(a.x, b.x);
        const overlapsX = maxX > lrMid.x && minX < lrMid.x + lrMid.width;
        const overlapsY = a.y > lrMid.y && a.y < lrMid.y + lrMid.height;
        expect(overlapsX && overlapsY).toBe(false);
      }
    }
  });

  test("midpointOfPolyline 返回折线总长度 50% 处坐标", () => {
    const mid = midpointOfPolyline([
      { x: 0, y: 0 },
      { x: 0, y: 100 },
      { x: 300, y: 100 },
    ]);
    // 总长 400，中点在第二段第 100 处 -> (100, 100)
    expect(mid).toEqual({ x: 100, y: 100 });
  });

  test("resolveEdgeLabelPositions 将完全重合的多个标签分散开", () => {
    const placed = resolveEdgeLabelPositions([
      { id: "e1", x: 200, y: 200, text: "分支一" },
      { id: "e2", x: 200, y: 200, text: "分支二" },
      { id: "e3", x: 200, y: 200, text: "分支三" },
    ]);
    const ys = [placed.e1.y, placed.e2.y, placed.e3.y];
    expect(new Set(ys).size).toBe(3);
  });

  test("computeFocusSets 正确计算节点 1 跳上下游与悬停边焦点", () => {
    const edges = [
      { id: "e1", source: "a", target: "b" },
      { id: "e2", source: "b", target: "c" },
      { id: "e3", source: "c", target: "d" },
    ];
    const nodeFocus = computeFocusSets(["a", "b", "c", "d"], edges, { nodeId: "b" });
    expect(nodeFocus.hasFocus).toBe(true);
    expect([...nodeFocus.activeNodes].sort()).toEqual(["a", "b", "c"]);
    expect([...nodeFocus.activeEdges].sort()).toEqual(["e1", "e2"]);

    const edgeFocus = computeFocusSets(["a", "b", "c", "d"], edges, { edgeId: "e2" });
    expect([...edgeFocus.activeNodes].sort()).toEqual(["b", "c"]);
    expect([...edgeFocus.activeEdges]).toEqual(["e2"]);

    const noFocus = computeFocusSets(["a", "b"], edges, { nodeId: null, edgeId: null });
    expect(noFocus.hasFocus).toBe(false);
    expect(noFocus.activeNodes.size).toBe(0);
    expect(noFocus.activeEdges.size).toBe(0);
  });

  test("snapOrthogonalRouteEndpoints 将首末点精准吸附到真实 Handle 圆心并保持正交", () => {
    const snapped = snapOrthogonalRouteEndpoints(
      [
        { x: 100, y: 120 },
        { x: 100, y: 180 },
        { x: 260, y: 180 },
        { x: 260, y: 240 },
      ],
      { x: 108, y: 110 },
      { x: 252, y: 248 },
      "TB"
    );
    expect(snapped[0]).toEqual({ x: 108, y: 110 });
    expect(snapped[snapped.length - 1]).toEqual({ x: 252, y: 248 });
    for (let i = 0; i < snapped.length - 1; i++) {
      const a = snapped[i];
      const b = snapped[i + 1];
      expect(Math.abs(a.x - b.x) < 0.5 || Math.abs(a.y - b.y) < 0.5).toBe(true);
    }
  });

  test("resolveEdgeLabelPositions 自动将压在节点上的标签避让到节点外部", () => {
    const node: NodeRect = { id: "brainstorm", x: 100, y: 100, width: 228, height: 134 };
    const placed = resolveEdgeLabelPositions(
      [{ id: "self", x: 120, y: 130, text: "自我澄清返工" }],
      [node]
    );
    const p = placed.self;
    const halfW = (6 * 11 + 18) / 2;
    const halfH = 11;
    const stillOverlaps =
      p.x - halfW < node.x + node.width &&
      p.x + halfW > node.x &&
      p.y - halfH < node.y + node.height &&
      p.y + halfH > node.y;
    expect(stillOverlaps).toBe(false);
  });

  test("前向无障碍边生成三次贝塞尔曲线指令并精准采样中点", () => {
    const res = buildSmoothBezierPath({ x: 100, y: 0 }, { x: 140, y: 160 }, "TB");
    expect(res.path.startsWith("M 100 0 C ")).toBe(true);
    expect(res.path.endsWith("140 160")).toBe(true);
    expect(res.mid.x).toBeCloseTo(120, 1);
    expect(res.mid.y).toBeCloseTo(80, 1);
  });

  test("主轴几乎共线时生成利落直线且中点精确居中", () => {
    const res = buildSmoothBezierPath({ x: 100, y: 0 }, { x: 101, y: 160 }, "TB");
    expect(res.path).toBe("M 100 0 L 101 160");
    expect(res.mid.x).toBeCloseTo(100.5, 1);
    expect(res.mid.y).toBeCloseTo(80, 1);
  });

  test("中间存在阻挡节点、回边或自环时自动回退至大圆弧避障路由", () => {
    const mid: NodeRect = { id: "mid", x: 60, y: 120, width: 200, height: 100 };
    expect(
      shouldUseSmoothBezier("a", "b", { x: 160, y: 80 }, { x: 160, y: 300 }, "TB", [mid])
    ).toBe(false);
    expect(
      shouldUseSmoothBezier("b", "a", { x: 160, y: 300 }, { x: 160, y: 80 }, "TB", [])
    ).toBe(false);
    expect(
      shouldUseSmoothBezier("a", "a", { x: 160, y: 80 }, { x: 160, y: 80 }, "TB", [])
    ).toBe(false);
    expect(
      shouldUseSmoothBezier("a", "b", { x: 160, y: 80 }, { x: 200, y: 260 }, "TB", [])
    ).toBe(true);
  });

  test("sampleCubicBezierPoint 正确计算起点、中点与终点坐标", () => {
    const p0 = { x: 0, y: 0 };
    const c1 = { x: 0, y: 50 };
    const c2 = { x: 100, y: 50 };
    const p3 = { x: 100, y: 100 };
    expect(sampleCubicBezierPoint(p0, c1, c2, p3, 0)).toEqual(p0);
    expect(sampleCubicBezierPoint(p0, c1, c2, p3, 1)).toEqual(p3);
    const mid = sampleCubicBezierPoint(p0, c1, c2, p3, 0.5);
    expect(mid.x).toBeCloseTo(50, 2);
    expect(mid.y).toBeCloseTo(50, 2);
  });

  test("resolveFlowEdgeMarkerId 返回裸 SVG marker ID（避免被 React Flow 重复包裹 url()）", () => {
    const id = resolveFlowEdgeMarkerId("idle");
    expect(id).toBe("zf-edge-marker-idle");
    expect(id.includes("url(")).toBe(false);
    expect(id.startsWith("#")).toBe(false);

    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-error)")).toBe("err");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-err)")).toBe("err");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-done)")).toBe("done");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-ok)")).toBe("done");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-waiting)")).toBe("waiting");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-warn)")).toBe("waiting");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-active)")).toBe("active");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-info)")).toBe("active");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-dynamic)")).toBe("dynamic");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-dynamic)")).toBe("dynamic");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-skipped)")).toBe("skipped");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-accent)")).toBe("accent");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-next-idle)")).toBe("idle");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-edge-idle)")).toBe("idle");
    expect(resolveFlowEdgeMarkerToneFromColor("var(--zf-border-strong)")).toBe("idle");
  });

  test("normalizeOutputKind 仅保留 next 与 error 并将历史 branch / end 归并为 next", () => {
    expect(normalizeOutputKind("next")).toBe("next");
    expect(normalizeOutputKind("error")).toBe("error");
    expect(normalizeOutputKind("branch")).toBe("next");
    expect(normalizeOutputKind("end")).toBe("next");
    expect(normalizeOutputKind(undefined)).toBe("next");
  });

  test("resolveTopoEdgePresentation 正确区分 next 各执行阶段与 error 异常回退", () => {
    const mkNode = (overrides: Partial<NodeRecord>): NodeRecord => ({
      flow_id: "f1",
      node_key: "n",
      parent_node_key: null,
      node_id: "n",
      title: "节点",
      dir_rel_path: "01-n",
      kind: "task",
      is_dynamic: false,
      mode: "standard",
      status: "pending",
      depends_on: [],
      outputs: [
        { id: "next", kind: "next", label: "下一步" },
        { id: "error", kind: "error", label: "异常" },
      ],
      active_output: null,
      agent_id: null,
      runtime_id: null,
      model_id: null,
      resume_session_id: null,
      last_summary: null,
      attempts: 0,
      rework_count: 0,
      human_turns: 0,
      started_at: null,
      finished_at: null,
      ...overrides,
    });
    const mkEdge = (overrides: Partial<EdgeRecord>): EdgeRecord => ({
      flow_id: "f1",
      edge_id: "e1",
      scope_node_key: null,
      source_key: "a",
      source_output: "next",
      target_key: "b",
      label: null,
      active: false,
      ...overrides,
    });

    const emptySet = new Set<string>();

    // 1. 未执行（idle）
    const idleRes = resolveTopoEdgePresentation(
      mkEdge({}),
      mkNode({ node_key: "a", status: "pending" }),
      mkNode({ node_key: "b", status: "pending" }),
      false,
      false,
      emptySet,
      emptySet
    );
    expect(idleRes).toEqual({
      stage: "idle",
      cls: "zf-edge-idle",
      markerTone: "idle",
      tone: "idle",
    });

    // 2. 等待审批/就绪前沿（waiting）
    const waitingRes = resolveTopoEdgePresentation(
      mkEdge({ active: true }),
      mkNode({ node_key: "a", status: "completed", active_output: "next" }),
      mkNode({ node_key: "b", status: "waiting_review" }),
      false,
      false,
      emptySet,
      emptySet
    );
    expect(waitingRes).toEqual({
      stage: "waiting",
      cls: "zf-edge-waiting",
      markerTone: "waiting",
      tone: "waiting",
    });

    // 3. 活跃执行中（active）
    const activeRes = resolveTopoEdgePresentation(
      mkEdge({ active: true }),
      mkNode({ node_key: "a", status: "completed", active_output: "next" }),
      mkNode({ node_key: "b", status: "running" }),
      false,
      false,
      new Set(["b"]),
      emptySet
    );
    expect(activeRes).toEqual({
      stage: "active",
      cls: "zf-edge-active",
      markerTone: "active",
      tone: "active",
    });

    // 4. 已完成（done，即使涉及动态节点，完成后也统一呈现绿色已完成）
    const doneRes = resolveTopoEdgePresentation(
      mkEdge({ active: true }),
      mkNode({ node_key: "a", status: "completed", active_output: "next" }),
      mkNode({ node_key: "b", status: "completed", is_dynamic: true }),
      false,
      false,
      emptySet,
      emptySet
    );
    expect(doneRes).toEqual({
      stage: "done",
      cls: "zf-edge-done",
      markerTone: "done",
      tone: "done",
    });

    // 5. 多出口未命中分支（skipped）
    const skippedRes = resolveTopoEdgePresentation(
      mkEdge({ source_output: "bugfix", active: false }),
      mkNode({
        node_key: "a",
        status: "completed",
        active_output: "feature",
        outputs: [
          { id: "feature", kind: "next", label: "特性" },
          { id: "bugfix", kind: "next", label: "调试" },
        ],
      }),
      mkNode({ node_key: "b", status: "skipped" }),
      false,
      false,
      emptySet,
      emptySet
    );
    expect(skippedRes).toEqual({
      stage: "skipped",
      cls: "zf-edge-skipped",
      markerTone: "skipped",
      tone: "skipped",
    });

    // 6. 动态节点的活跃前沿同样严格按执行阶段着色（active），不被动态属性覆盖
    const dynActiveRes = resolveTopoEdgePresentation(
      mkEdge({ active: true }),
      mkNode({ node_key: "a", status: "completed", active_output: "next" }),
      mkNode({ node_key: "b", status: "running", is_dynamic: true }),
      false,
      false,
      emptySet,
      new Set(["b"])
    );
    expect(dynActiveRes).toEqual({
      stage: "active",
      cls: "zf-edge-active",
      markerTone: "active",
      tone: "active",
    });

    // 7. 动态节点尚未到达的后继边严格呈现未执行阶段（idle）
    const dynIdleRes = resolveTopoEdgePresentation(
      mkEdge({ active: false }),
      mkNode({ node_key: "a", status: "running", is_dynamic: true }),
      mkNode({ node_key: "b", status: "pending", is_dynamic: true }),
      false,
      false,
      emptySet,
      emptySet
    );
    expect(dynIdleRes).toEqual({
      stage: "idle",
      cls: "zf-edge-idle",
      markerTone: "idle",
      tone: "idle",
    });

    // 8. 异常回退（error，活跃返工带 is-active）
    const errActiveRes = resolveTopoEdgePresentation(
      mkEdge({ source_output: "error", active: true }),
      mkNode({ node_key: "a", status: "completed", active_output: "error" }),
      mkNode({ node_key: "b", status: "running" }),
      false,
      false,
      new Set(["b"]),
      emptySet
    );
    expect(errActiveRes).toEqual({
      stage: "error",
      cls: "zf-edge-error is-active",
      markerTone: "err",
      tone: "error",
    });
  });
});

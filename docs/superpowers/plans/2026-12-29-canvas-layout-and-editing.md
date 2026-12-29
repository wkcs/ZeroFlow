# 画布自动布局、正交避障连线与编辑体验重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 ZeroFlow 桌面端四处画布引入 `elkjs` 分层正交避障布局与三级连线路由，并在编排工坊补齐 draw.io / n8n 级编辑体验，彻底消除节点与连线重叠遮挡问题。

**Architecture:** 新增 `apps/desktop/src/components/studio/canvas/` 模块目录，按单一职责拆分类型定义、ELK 布局封装、实时避障多轨路由器、参考线计算、对齐/推开/克隆纯函数、统一 Undo/Redo Hook 与悬浮 UI 组件；现有 `WorkflowStudioView`、`FlowTopologyGraph`、`WorkflowPreviewCanvas`、`GhostPlanGateEditor` 共享同一套布局与边路由内核。`.zf.layout.json` 保持 `schema: "zeroflow-layout/v1"` 向后兼容，零 Rust 后端改动。

**Tech Stack:** React 19、TypeScript 5.8、`@xyflow/react` v12、`elkjs`、`lucide-react`、`bun:test`、Vite 6

## Global Constraints

- 对话、文档与新增/修改的代码注释统一使用**中文**。
- **React Hooks 铁律**：严禁在任何提前 `return` 之后调用 Hook。
- **UI/CSS 红线**：禁止硬编码色值（`#hex` / 语义 `rgba(...)`）与阴影，统一使用 `--zf-*` 三层 Token；全站字号 ≥ `11px`；禁止 `transition: all`（必须显式列出属性）；字重仅使用 `400/500/600`；纯图标按钮必须同时提供 `title` 与 `aria-label`。
- **SVG Marker 唯一性**：保留各 React Flow 实例唯一 `id`（`zf-studio-flow`、`zf-topology-flow`、`zf-market-preview-flow`）。
- **只读保护**：内置/插件只读工作流禁用拖拽、参考线、重连、快捷建节点、对齐、复制粘贴与方向键微调，仅保留 `TB`/`LR` 视图切换（不标脏）、悬停链路高亮、缩放 HUD 与 Fit View。
- **无后端变更**：不修改 `crates/` 任何文件；未经用户明确要求不执行 `git push`。
- **包管理与测试**：安装依赖使用 `cd apps/desktop && yarn add ...`；单元测试使用 `cd apps/desktop && bun test ...`；构建校验使用 `cd apps/desktop && npx tsc --noEmit && npm run build`。

---

### Task 1: 安装 `elkjs`、基础类型定义、布局 JSON 编解码与快捷键注册

**Files:**
- Modify: `apps/desktop/package.json`（通过 `yarn add elkjs`）
- Create: `apps/desktop/src/components/studio/canvas/types.ts`
- Modify: `apps/desktop/src/platform/shortcuts.ts`
- Modify: `apps/desktop/src/components/studio/studioModel.ts:439-452`
- Modify: `apps/desktop/src/components/studio/studioLayout.ts:34-55`
- Test: `apps/desktop/tests/layoutSerialization.test.ts`

**Interfaces:**
- Produces in `canvas/types.ts`:
  - `LayoutDirection = "TB" | "LR"`
  - `Point = { x: number; y: number }`
  - `NodeRect = { id: string; x: number; y: number; width: number; height: number }`
  - `EdgeRoute = { points: Point[]; labelPos?: Point }`
  - `SnapGuide = { axis: "x" | "y"; value: number }`
  - `AlignMode = "left" | "centerX" | "right" | "top" | "centerY" | "bottom"`
  - `DistributeAxis = "horizontal" | "vertical"`
  - `LayoutJsonV1 = { schema: "zeroflow-layout/v1"; direction?: LayoutDirection; nodes: Record<string, { x: number; y: number; collapsed?: boolean }>; edgeRoutes?: Record<string, EdgeRoute> }`
  - `CanvasHistorySnapshot = { yaml: string; positions: Record<string, Point>; direction: LayoutDirection; edgeRoutes: Record<string, EdgeRoute> }`
- Produces in `studioModel.ts`:
  - `serializeLayoutSignature(positions, direction?: LayoutDirection): string`
  - `parseLayoutJson(raw: string | null | undefined): { positions: Record<string, Point>; direction: LayoutDirection; edgeRoutes: Record<string, EdgeRoute> }`
  - `serializeLayoutJson(positions, direction, edgeRoutes): string`
- Produces in `shortcuts.ts`:
  - `studioCopy`, `studioPaste`, `studioDuplicate`, `studioFitView`

- [ ] **Step 1: 安装 `elkjs`**

Run: `cd apps/desktop && yarn add elkjs`
Expected: `package.json` 的 `dependencies` 新增 `"elkjs"`，且 `yarn.lock` 更新成功。

- [ ] **Step 2: 编写布局序列化与尺寸估算的失败测试**

创建 `apps/desktop/tests/layoutSerialization.test.ts`：

```ts
import { describe, expect, test } from "bun:test";
import {
  parseLayoutJson,
  serializeLayoutJson,
  serializeLayoutSignature,
} from "../src/components/studio/studioModel";
import {
  CARD_MAX_WIDTH,
  computeNodeCardWidth,
} from "../src/components/studio/studioLayout";

describe("layout JSON v1 serialization", () => {
  test("兼容旧版仅包含 nodes 的 layout.json，默认 direction 为 TB", () => {
    const legacy = JSON.stringify({
      schema: "zeroflow-layout/v1",
      nodes: { intake: { x: 100.4, y: 200.6, collapsed: false } },
    });
    const parsed = parseLayoutJson(legacy);
    expect(parsed.direction).toBe("TB");
    expect(parsed.positions).toEqual({ intake: { x: 100.4, y: 200.6 } });
    expect(parsed.edgeRoutes).toEqual({});
  });

  test("无损往返 direction 与 edgeRoutes 并取整坐标", () => {
    const json = serializeLayoutJson(
      { intake: { x: 120.7, y: 40.2 } },
      "LR",
      {
        e1: {
          points: [
            { x: 120.4, y: 80.6 },
            { x: 260.9, y: 80.1 },
          ],
          labelPos: { x: 190.2, y: 80.4 },
        },
      }
    );
    const parsed = parseLayoutJson(json);
    expect(parsed.direction).toBe("LR");
    expect(parsed.positions.intake).toEqual({ x: 121, y: 40 });
    expect(parsed.edgeRoutes.e1.points).toEqual([
      { x: 120, y: 81 },
      { x: 261, y: 80 },
    ]);
    expect(parsed.edgeRoutes.e1.labelPos).toEqual({ x: 190, y: 80 });
  });

  test("非法 JSON 安全返回空默认值", () => {
    const parsed = parseLayoutJson("{not-valid");
    expect(parsed).toEqual({ positions: {}, direction: "TB", edgeRoutes: {} });
  });

  test("serializeLayoutSignature 在 direction 变化时签名不同", () => {
    const pos = { a: { x: 10, y: 20 } };
    expect(serializeLayoutSignature(pos, "TB")).not.toBe(
      serializeLayoutSignature(pos, "LR")
    );
  });

  test("computeNodeCardWidth 上限与 CARD_MAX_WIDTH 一致（4 端口不再被 300px 夹断）", () => {
    expect(CARD_MAX_WIDTH).toBe(420);
    expect(computeNodeCardWidth(4)).toBe(388);
    expect(computeNodeCardWidth(8)).toBe(420);
  });
});
```

- [ ] **Step 3: 运行测试确认失败**

Run: `cd apps/desktop && bun test tests/layoutSerialization.test.ts`
Expected: FAIL（`parseLayoutJson`、`serializeLayoutJson`、`CARD_MAX_WIDTH` 尚未导出）。

- [ ] **Step 4: 创建 `canvas/types.ts` 并更新 `studioModel.ts`、`studioLayout.ts`、`shortcuts.ts`**

创建 `apps/desktop/src/components/studio/canvas/types.ts`：

```ts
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
```

在 `apps/desktop/src/components/studio/studioLayout.ts` 顶部补充 `CARD_MAX_WIDTH` 并让 `computeNodeCardWidth` 钳制在该上限，同时允许 `estimateStudioNodeSize` 接收可选 `direction`（`LR` 下端口竖排，不需要按端口数拉宽卡片）：

```ts
export const CARD_MAX_WIDTH = 420;
const DEFAULT_CONTROL_SIZE: NodeDimensions = { width: 88, height: 34 };
const DEFAULT_CARD_WIDTH = 228;
const DEFAULT_CARD_HEIGHT = 122;

export function computeNodeCardWidth(
  portCount: number,
  baseWidth = DEFAULT_CARD_WIDTH,
  direction: "TB" | "LR" = "TB"
): number {
  if (direction === "LR") {
    return Math.min(CARD_MAX_WIDTH, Math.max(baseWidth, 240));
  }
  return Math.min(
    CARD_MAX_WIDTH,
    Math.max(baseWidth, Math.max(1, portCount) * 92 + 20)
  );
}

export function estimateStudioNodeSize(
  node: LayoutNodeInput,
  options?: Pick<LayoutOptions, "cardWidth" | "cardHeight" | "controlSize"> & {
    direction?: "TB" | "LR";
  }
): NodeDimensions {
  if (node.kind === "start" || node.kind === "end") {
    return options?.controlSize ?? DEFAULT_CONTROL_SIZE;
  }
  const direction = options?.direction ?? "TB";
  const baseWidth = options?.cardWidth ?? DEFAULT_CARD_WIDTH;
  const baseHeight = options?.cardHeight ?? DEFAULT_CARD_HEIGHT;
  const width = computeNodeCardWidth(node.outputs.length, baseWidth, direction);
  // LR 模式下输出端口位于右侧竖排，按端口数动态预留高度避免重叠
  const height =
    direction === "LR"
      ? Math.max(baseHeight, Math.max(1, node.outputs.length) * 30 + 36)
      : Math.max(baseHeight, 134);
  return { width, height };
}
```

在 `apps/desktop/src/components/studio/studioModel.ts` 扩展 `serializeLayoutSignature` 并新增 `parseLayoutJson`、`serializeLayoutJson`：

```ts
import type { EdgeRoute, LayoutDirection, LayoutJsonV1, Point } from "./canvas/types";

export function serializeLayoutSignature(
  positions: Record<string, { x: number; y: number }>,
  direction: LayoutDirection = "TB"
): string {
  const keys = Object.keys(positions).sort();
  const nodesSig = keys
    .map((k) => `${k}:${Math.round(positions[k].x)},${Math.round(positions[k].y)}`)
    .join("|");
  return `dir=${direction}::${nodesSig}`;
}

/** 解析 `.zf.layout.json`（向后兼容仅包含 nodes 的旧文件）。 */
export function parseLayoutJson(raw: string | null | undefined): {
  positions: Record<string, Point>;
  direction: LayoutDirection;
  edgeRoutes: Record<string, EdgeRoute>;
} {
  if (!raw?.trim()) {
    return { positions: {}, direction: "TB", edgeRoutes: {} };
  }
  try {
    const parsed = JSON.parse(raw) as Partial<LayoutJsonV1> | null;
    if (!parsed || typeof parsed !== "object") {
      return { positions: {}, direction: "TB", edgeRoutes: {} };
    }
    const direction: LayoutDirection = parsed.direction === "LR" ? "LR" : "TB";
    const positions: Record<string, Point> = {};
    if (parsed.nodes && typeof parsed.nodes === "object") {
      for (const [k, v] of Object.entries(parsed.nodes)) {
        if (v && Number.isFinite(v.x) && Number.isFinite(v.y)) {
          positions[k] = { x: v.x, y: v.y };
        }
      }
    }
    const edgeRoutes: Record<string, EdgeRoute> = {};
    if (parsed.edgeRoutes && typeof parsed.edgeRoutes === "object") {
      for (const [eid, r] of Object.entries(parsed.edgeRoutes)) {
        if (!r || !Array.isArray(r.points) || r.points.length < 2) continue;
        const pts = r.points.filter(
          (p): p is Point => Boolean(p) && Number.isFinite(p.x) && Number.isFinite(p.y)
        );
        if (pts.length < 2) continue;
        const labelPos =
          r.labelPos && Number.isFinite(r.labelPos.x) && Number.isFinite(r.labelPos.y)
            ? { x: r.labelPos.x, y: r.labelPos.y }
            : undefined;
        edgeRoutes[eid] = labelPos ? { points: pts, labelPos } : { points: pts };
      }
    }
    return { positions, direction, edgeRoutes };
  } catch {
    return { positions: {}, direction: "TB", edgeRoutes: {} };
  }
}

/** 序列化 `.zf.layout.json`（所有坐标统一四舍五入取整）。 */
export function serializeLayoutJson(
  positions: Record<string, Point>,
  direction: LayoutDirection,
  edgeRoutes: Record<string, EdgeRoute> = {}
): string {
  const nodes: LayoutJsonV1["nodes"] = {};
  for (const [k, pos] of Object.entries(positions)) {
    nodes[k] = { x: Math.round(pos.x), y: Math.round(pos.y), collapsed: false };
  }
  const routes: Record<string, EdgeRoute> = {};
  for (const [eid, r] of Object.entries(edgeRoutes)) {
    if (!r.points || r.points.length < 2) continue;
    const pts = r.points.map((p) => ({ x: Math.round(p.x), y: Math.round(p.y) }));
    routes[eid] = r.labelPos
      ? {
          points: pts,
          labelPos: { x: Math.round(r.labelPos.x), y: Math.round(r.labelPos.y) },
        }
      : { points: pts };
  }
  const payload: LayoutJsonV1 = {
    schema: "zeroflow-layout/v1",
    direction,
    nodes,
    ...(Object.keys(routes).length > 0 ? { edgeRoutes: routes } : {}),
  };
  return JSON.stringify(payload, null, 2);
}
```

在 `apps/desktop/src/platform/shortcuts.ts` 的 `SHORTCUTS` 中新增：

```ts
  studioCopy: { key: "c", label: "C", mod: true },
  studioPaste: { key: "v", label: "V", mod: true },
  studioDuplicate: { key: "d", label: "D", mod: true },
  studioFitView: { key: "0", label: "0", mod: true },
```

- [ ] **Step 5: 运行测试确认通过**

Run: `cd apps/desktop && bun test tests/layoutSerialization.test.ts`
Expected: PASS（5 个用例全部通过）。

- [ ] **Step 6: 提交**

```bash
git add apps/desktop/package.json apps/desktop/yarn.lock apps/desktop/src/components/studio/canvas/types.ts apps/desktop/src/components/studio/studioModel.ts apps/desktop/src/components/studio/studioLayout.ts apps/desktop/src/platform/shortcuts.ts apps/desktop/tests/layoutSerialization.test.ts
git commit -m "feat(studio): 引入 elkjs 依赖并扩展布局 v1 编解码与画布快捷键"
```

---

### Task 2: 三级连线路由、回边分轨、自环回路、标签防碰撞与焦点链路（`edgeRouter.ts`）

**Files:**
- Create: `apps/desktop/src/components/studio/canvas/edgeRouter.ts`
- Test: `apps/desktop/tests/edgeRouter.test.ts`

**Interfaces:**
- Consumes: `Point`, `NodeRect`, `EdgeRoute`, `LayoutDirection` from `./types`
- Produces:
  - `buildRoundedOrthogonalPath(points: Point[], borderRadius?: number): string`
  - `buildSelfLoopRoute(rect: NodeRect, sourcePos: Point, targetPos: Point, direction: LayoutDirection, loopIndex: number): EdgeRoute`
  - `assignBackEdgeLanes(edges: RoutableEdge[], direction: LayoutDirection): Record<string, number>`
  - `buildFallbackEdgeRoute(params: FallbackRouteParams): EdgeRoute`
  - `resolveEdgeLabelPositions(labels: EdgeLabelBox[]): Record<string, Point>`
  - `computeFocusSets(nodes, edges, focus: { nodeId?: string | null; edgeId?: string | null }): { activeNodes: Set<string>; activeEdges: Set<string>; hasFocus: boolean }`

- [ ] **Step 1: 编写失败测试 `apps/desktop/tests/edgeRouter.test.ts`**

```ts
import { describe, expect, test } from "bun:test";
import {
  assignBackEdgeLanes,
  buildFallbackEdgeRoute,
  buildRoundedOrthogonalPath,
  buildSelfLoopRoute,
  computeFocusSets,
  resolveEdgeLabelPositions,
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

  test("前向避障路径绕开正中障碍节点包围盒", () => {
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
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd apps/desktop && bun test tests/edgeRouter.test.ts`
Expected: FAIL（模块不存在）。

- [ ] **Step 3: 实现 `apps/desktop/src/components/studio/canvas/edgeRouter.ts`**

```ts
import type { EdgeRoute, LayoutDirection, NodeRect, Point } from "./types";

export interface RoutableEdge {
  id: string;
  source: string;
  target: string;
  sx: number;
  sy: number;
  tx: number;
  ty: number;
}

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

export interface EdgeLabelBox {
  id: string;
  x: number;
  y: number;
  text: string;
}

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

/** 将折线点序列转换为带圆角的 SVG path 字符串。 */
export function buildRoundedOrthogonalPath(
  rawPoints: Point[],
  borderRadius = 10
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

  // 前向边：先尝试标准 3 段正交折线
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

/** 贪心检测并错开相互重叠的边标签胶囊。 */
export function resolveEdgeLabelPositions(
  labels: EdgeLabelBox[]
): Record<string, Point> {
  const placed: Array<{ x: number; y: number; w: number; h: number }> = [];
  const result: Record<string, Point> = {};

  const overlaps = (
    a: { x: number; y: number; w: number; h: number },
    b: { x: number; y: number; w: number; h: number }
  ): boolean =>
    Math.abs(a.x - b.x) < (a.w + b.w) / 2 + 6 &&
    Math.abs(a.y - b.y) < (a.h + b.h) / 2 + 4;

  const sorted = [...labels].sort((a, b) => a.y - b.y || a.x - b.x || a.id.localeCompare(b.id));
  for (const lb of sorted) {
    const w = Math.max(44, lb.text.length * 11 + 18);
    const h = 22;
    let cx = lb.x;
    let cy = lb.y;

    for (let attempt = 0; attempt < 8; attempt++) {
      const box = { x: cx, y: cy, w, h };
      if (!placed.some((p) => overlaps(box, p))) {
        placed.push(box);
        break;
      }
      const step = Math.ceil((attempt + 1) / 2) * 26;
      const sign = attempt % 2 === 0 ? 1 : -1;
      cy = lb.y + sign * step;
      if (attempt === 7) {
        placed.push({ x: cx, y: cy, w, h });
      }
    }
    result[lb.id] = { x: Math.round(cx), y: Math.round(cy) };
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
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd apps/desktop && bun test tests/edgeRouter.test.ts`
Expected: PASS（6 个用例全部通过）。

- [ ] **Step 5: 提交**

```bash
git add apps/desktop/src/components/studio/canvas/edgeRouter.ts apps/desktop/tests/edgeRouter.test.ts
git commit -m "feat(studio): 新增三级正交避障连线路由、回边分轨与标签避让"
```

---

### Task 3: ELK 分层正交布局引擎（`elkLayout.ts`）

**Files:**
- Create: `apps/desktop/src/components/studio/canvas/elkLayout.ts`
- Test: `apps/desktop/tests/elkLayout.test.ts`

**Interfaces:**
- Consumes: `LayoutNodeInput`, `LayoutEdgeInput`, `NodeDimensions`, `estimateStudioNodeSize` from `../studioLayout`; `LayoutDirection`, `EdgeRoute`, `Point` from `./types`
- Produces:
  - `StudioLayoutResult = { positions: Record<string, Point>; edgeRoutes: Record<string, EdgeRoute>; direction: LayoutDirection }`
  - `computeElkLayout(nodes: LayoutNodeInput[], edges: LayoutEdgeInput[], options?: ElkLayoutOptions): Promise<StudioLayoutResult>`

- [ ] **Step 1: 编写失败测试 `apps/desktop/tests/elkLayout.test.ts`**

用 `superpowers` 同构复杂图（多出口分诊、并行三分支、跨层长边、多条回边、自环）验证 `TB` 和 `LR` 两个方向下节点零重叠且每条边输出有效正交路径。

```ts
import { describe, expect, test } from "bun:test";
import { computeElkLayout } from "../src/components/studio/canvas/elkLayout";
import type { LayoutEdgeInput, LayoutNodeInput } from "../src/components/studio/studioLayout";
import type { NodeRect } from "../src/components/studio/canvas/types";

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
    const rects: NodeRect[] = COMPLEX_NODES.map((n) => ({
      id: n.id,
      x: res.positions[n.id].x,
      y: res.positions[n.id].y,
      width: measured[n.id]?.width ?? 228,
      height: measured[n.id]?.height ?? 134,
    }));
    for (let i = 0; i < rects.length; i++) {
      for (let j = i + 1; j < rects.length; j++) {
        expect(rectsOverlap(rects[i], rects[j])).toBe(false);
      }
    }
    expect(res.positions.start.y).toBeLessThan(res.positions.intake.y);
    expect(res.positions["verify-and-finish"].y).toBeLessThan(res.positions.end.y);
    for (const e of COMPLEX_EDGES) {
      expect(res.edgeRoutes[e.id]?.points.length).toBeGreaterThanOrEqual(2);
    }
  });

  test("LR 方向下复杂图无节点重叠且从左到右排布", async () => {
    const res = await computeElkLayout(COMPLEX_NODES, COMPLEX_EDGES, {
      direction: "LR",
    });
    expect(res.direction).toBe("LR");
    expect(res.positions.start.x).toBeLessThan(res.positions.intake.x);
    expect(res.positions["verify-and-finish"].x).toBeLessThan(res.positions.end.x);
    for (const e of COMPLEX_EDGES) {
      expect(res.edgeRoutes[e.id]?.points.length).toBeGreaterThanOrEqual(2);
    }
  });

  test("空节点集合直接返回空结果", async () => {
    const res = await computeElkLayout([], [], { direction: "TB" });
    expect(res).toEqual({ positions: {}, edgeRoutes: {}, direction: "TB" });
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd apps/desktop && bun test tests/elkLayout.test.ts`
Expected: FAIL（模块不存在）。

- [ ] **Step 3: 实现 `apps/desktop/src/components/studio/canvas/elkLayout.ts`**

```ts
import type { ElkExtendedEdge, ElkNode, ElkPort } from "elkjs/lib/elk-api";
import {
  estimateStudioNodeSize,
  type LayoutEdgeInput,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../studioLayout";
import { midpointOfPolyline } from "./edgeRouter";
import type { EdgeRoute, LayoutDirection, Point } from "./types";

export interface ElkLayoutOptions {
  direction?: LayoutDirection;
  measuredSizes?: Record<string, NodeDimensions>;
  cardWidth?: number;
  cardHeight?: number;
  controlSize?: NodeDimensions;
  nodeSpacing?: number;
  layerSpacing?: number;
}

export interface StudioLayoutResult {
  positions: Record<string, Point>;
  edgeRoutes: Record<string, EdgeRoute>;
  direction: LayoutDirection;
}

interface ElkInstanceLike {
  layout: (graph: ElkNode) => Promise<ElkNode>;
}

let elkPromise: Promise<ElkInstanceLike> | null = null;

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
    .filter((e) => nodeMap.has(e.source) && nodeMap.has(e.target))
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
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd apps/desktop && bun test tests/elkLayout.test.ts`
Expected: PASS（3 个用例全部通过）。

- [ ] **Step 5: 提交**

```bash
git add apps/desktop/src/components/studio/canvas/elkLayout.ts apps/desktop/tests/elkLayout.test.ts
git commit -m "feat(studio): 实现基于 elkjs 的 TB/LR 分层正交布局引擎"
```

---

### Task 4: 智能参考线、网格吸附与多选对齐/分布/下游推开/节点克隆纯函数

**Files:**
- Create: `apps/desktop/src/components/studio/canvas/snapGuides.ts`
- Create: `apps/desktop/src/components/studio/canvas/layoutOps.ts`
- Test: `apps/desktop/tests/snapGuides.test.ts`
- Test: `apps/desktop/tests/layoutOps.test.ts`

**Interfaces:**
- Produces in `snapGuides.ts`:
  - `computeSnapPosition(dragging: NodeRect, others: NodeRect[], options?: { zoom?: number; threshold?: number; gridEnabled?: boolean; gridSize?: number }): { x: number; y: number; guides: SnapGuide[] }`
- Produces in `layoutOps.ts`:
  - `alignNodeRects(rects: NodeRect[], mode: AlignMode): Record<string, Point>`
  - `distributeNodeRects(rects: NodeRect[], axis: DistributeAxis): Record<string, Point>`
  - `pushDownstreamPositions(params): Record<string, Point>`
  - `findOpenNodePosition(desired: Point, size: { width: number; height: number }, existing: NodeRect[]): Point`
  - `cloneNodeSelection(params): { nodes; edges; idMap; positions }`

- [ ] **Step 1: 编写失败测试 `snapGuides.test.ts` 与 `layoutOps.test.ts`**

`apps/desktop/tests/snapGuides.test.ts`:

```ts
import { describe, expect, test } from "bun:test";
import { computeSnapPosition } from "../src/components/studio/canvas/snapGuides";
import type { NodeRect } from "../src/components/studio/canvas/types";

describe("computeSnapPosition", () => {
  const others: NodeRect[] = [
    { id: "anchor", x: 200, y: 100, width: 200, height: 100 },
  ];

  test("接近其他节点左边缘或中心线时自动吸附并产出参考线", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 203, y: 260, width: 200, height: 100 },
      others,
      { zoom: 1, threshold: 6 }
    );
    expect(res.x).toBe(200);
    expect(res.y).toBe(260);
    expect(res.guides.some((g) => g.axis === "x" && g.value === 200)).toBe(true);
  });

  test("超出阈值不吸附且不显示参考线", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 240, y: 260, width: 200, height: 100 },
      others,
      { zoom: 1, threshold: 6 }
    );
    expect(res.x).toBe(240);
    expect(res.guides).toHaveLength(0);
  });

  test("开启网格吸附时对齐到 8px 栅格", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 13, y: 27, width: 200, height: 100 },
      [],
      { gridEnabled: true, gridSize: 8 }
    );
    expect(res.x).toBe(16);
    expect(res.y).toBe(24);
  });
});
```

`apps/desktop/tests/layoutOps.test.ts`:

```ts
import { describe, expect, test } from "bun:test";
import {
  alignNodeRects,
  distributeNodeRects,
  findOpenNodePosition,
  pushDownstreamPositions,
} from "../src/components/studio/canvas/layoutOps";
import type { NodeRect } from "../src/components/studio/canvas/types";

describe("layoutOps", () => {
  const rects: NodeRect[] = [
    { id: "a", x: 100, y: 100, width: 100, height: 60 },
    { id: "b", x: 300, y: 140, width: 140, height: 80 },
    { id: "c", x: 500, y: 200, width: 100, height: 60 },
  ];

  test("左对齐与垂直居中对齐", () => {
    const left = alignNodeRects(rects, "left");
    expect(left.a.x).toBe(100);
    expect(left.b.x).toBe(100);
    expect(left.c.x).toBe(100);

    const midY = alignNodeRects(rects, "centerY");
    const centers = rects.map((r) => midY[r.id].y + r.height / 2);
    expect(Math.max(...centers) - Math.min(...centers)).toBeLessThanOrEqual(1);
  });

  test("水平等距分布保持首尾不变", () => {
    const out = distributeNodeRects(rects, "horizontal");
    expect(out.a.x).toBe(100);
    expect(out.c.x).toBe(500);
    const gap1 = out.b.x - (out.a.x + 100);
    const gap2 = out.c.x - (out.b.x + 140);
    expect(Math.abs(gap1 - gap2)).toBeLessThanOrEqual(1);
  });

  test("pushDownstreamPositions 将重叠的下游节点整体沿 TB 推开", () => {
    const pushed = pushDownstreamPositions({
      insertedRect: { id: "new", x: 100, y: 140, width: 220, height: 120 },
      downstreamIds: ["b", "c"],
      positions: { b: { x: 100, y: 160 }, c: { x: 100, y: 340 } },
      sizes: { b: { width: 220, height: 120 }, c: { width: 220, height: 120 } },
      direction: "TB",
      gap: 56,
    });
    expect(pushed.b.y).toBeGreaterThanOrEqual(140 + 120 + 56);
    expect(pushed.c.y - pushed.b.y).toBe(180);
  });

  test("findOpenNodePosition 避开已被占用的视口中心位置", () => {
    const pos = findOpenNodePosition(
      { x: 100, y: 100 },
      { width: 220, height: 120 },
      [{ id: "occ", x: 100, y: 100, width: 220, height: 120 }]
    );
    expect(pos.x !== 100 || pos.y !== 100).toBe(true);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd apps/desktop && bun test tests/snapGuides.test.ts tests/layoutOps.test.ts`
Expected: FAIL（模块不存在）。

- [ ] **Step 3: 实现 `snapGuides.ts` 与 `layoutOps.ts`**

创建 `apps/desktop/src/components/studio/canvas/snapGuides.ts`：

```ts
import type { NodeRect, SnapGuide } from "./types";

export interface SnapOptions {
  zoom?: number;
  threshold?: number;
  gridEnabled?: boolean;
  gridSize?: number;
}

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

  let bestDx = threshold + 1;
  let bestDy = threshold + 1;
  let snapX = dragging.x;
  let snapY = dragging.y;
  let guideX: number | null = null;
  let guideY: number | null = null;

  const dragXs = [
    { offset: 0, value: dragging.x },
    { offset: dragging.width / 2, value: dragging.x + dragging.width / 2 },
    { offset: dragging.width, value: dragging.x + dragging.width },
  ];
  const dragYs = [
    { offset: 0, value: dragging.y },
    { offset: dragging.height / 2, value: dragging.y + dragging.height / 2 },
    { offset: dragging.height, value: dragging.y + dragging.height },
  ];

  for (const o of others) {
    if (o.id === dragging.id) continue;
    const targetXs = [o.x, o.x + o.width / 2, o.x + o.width];
    const targetYs = [o.y, o.y + o.height / 2, o.y + o.height];

    for (const dxPoint of dragXs) {
      for (const tx of targetXs) {
        const diff = Math.abs(dxPoint.value - tx);
        if (diff <= threshold && diff < bestDx) {
          bestDx = diff;
          snapX = tx - dxPoint.offset;
          guideX = tx;
        }
      }
    }
    for (const dyPoint of dragYs) {
      for (const ty of targetYs) {
        const diff = Math.abs(dyPoint.value - ty);
        if (diff <= threshold && diff < bestDy) {
          bestDy = diff;
          snapY = ty - dyPoint.offset;
          guideY = ty;
        }
      }
    }
  }

  const guides: SnapGuide[] = [];
  if (guideX !== null) guides.push({ axis: "x", value: Math.round(guideX) });
  if (guideY !== null) guides.push({ axis: "y", value: Math.round(guideY) });

  return {
    x: Math.round(snapX),
    y: Math.round(snapY),
    guides,
  };
}
```

创建 `apps/desktop/src/components/studio/canvas/layoutOps.ts`：

```ts
import type { AlignMode, DistributeAxis, LayoutDirection, NodeRect, Point } from "./types";

/** 对多选节点执行对齐操作，返回各节点新坐标（取整）。 */
export function alignNodeRects(
  rects: NodeRect[],
  mode: AlignMode
): Record<string, Point> {
  if (rects.length < 2) return {};
  const minX = Math.min(...rects.map((r) => r.x));
  const maxX = Math.max(...rects.map((r) => r.x + r.width));
  const minY = Math.min(...rects.map((r) => r.y));
  const maxY = Math.max(...rects.map((r) => r.y + r.height));
  const midX = (minX + maxX) / 2;
  const midY = (minY + maxY) / 2;

  const out: Record<string, Point> = {};
  for (const r of rects) {
    switch (mode) {
      case "left":
        out[r.id] = { x: Math.round(minX), y: Math.round(r.y) };
        break;
      case "centerX":
        out[r.id] = { x: Math.round(midX - r.width / 2), y: Math.round(r.y) };
        break;
      case "right":
        out[r.id] = { x: Math.round(maxX - r.width), y: Math.round(r.y) };
        break;
      case "top":
        out[r.id] = { x: Math.round(r.x), y: Math.round(minY) };
        break;
      case "centerY":
        out[r.id] = { x: Math.round(r.x), y: Math.round(midY - r.height / 2) };
        break;
      case "bottom":
        out[r.id] = { x: Math.round(r.x), y: Math.round(maxY - r.height) };
        break;
    }
  }
  return out;
}

/** 对 ≥ 3 个选中节点执行水平或垂直等距分布。 */
export function distributeNodeRects(
  rects: NodeRect[],
  axis: DistributeAxis
): Record<string, Point> {
  if (rects.length < 3) return {};
  const sorted = [...rects].sort((a, b) =>
    axis === "horizontal" ? a.x - b.x : a.y - b.y
  );
  const first = sorted[0];
  const last = sorted[sorted.length - 1];
  const totalSpan =
    axis === "horizontal"
      ? last.x + last.width - first.x
      : last.y + last.height - first.y;
  const sumSize = sorted.reduce(
    (acc, r) => acc + (axis === "horizontal" ? r.width : r.height),
    0
  );
  const gap = (totalSpan - sumSize) / (sorted.length - 1);

  const out: Record<string, Point> = {};
  let cursor = axis === "horizontal" ? first.x : first.y;
  sorted.forEach((r, idx) => {
    if (idx === 0) {
      out[r.id] = { x: Math.round(r.x), y: Math.round(r.y) };
    } else if (idx === sorted.length - 1) {
      out[r.id] = { x: Math.round(r.x), y: Math.round(r.y) };
    } else if (axis === "horizontal") {
      out[r.id] = { x: Math.round(cursor), y: Math.round(r.y) };
    } else {
      out[r.id] = { x: Math.round(r.x), y: Math.round(cursor) };
    }
    cursor += (axis === "horizontal" ? r.width : r.height) + gap;
  });
  return out;
}

/** 在边中点插入新节点后，若与下游节点间距不足则整体平移下游可达节点。 */
export function pushDownstreamPositions(params: {
  insertedRect: NodeRect;
  downstreamIds: string[];
  positions: Record<string, Point>;
  sizes: Record<string, { width: number; height: number }>;
  direction: LayoutDirection;
  gap?: number;
}): Record<string, Point> {
  const { insertedRect, downstreamIds, positions, sizes, direction } = params;
  const gap = params.gap ?? 56;
  const result: Record<string, Point> = {};
  let shift = 0;

  for (const id of downstreamIds) {
    const p = positions[id];
    if (!p) continue;
    const sz = sizes[id] ?? { width: 228, height: 134 };
    if (direction === "LR") {
      const horizOverlap =
        p.y < insertedRect.y + insertedRect.height + 24 &&
        p.y + sz.height > insertedRect.y - 24;
      if (horizOverlap) {
        const needed = insertedRect.x + insertedRect.width + gap - p.x;
        if (needed > shift) shift = needed;
      }
    } else {
      const vertOverlap =
        p.x < insertedRect.x + insertedRect.width + 24 &&
        p.x + sz.width > insertedRect.x - 24;
      if (vertOverlap) {
        const needed = insertedRect.y + insertedRect.height + gap - p.y;
        if (needed > shift) shift = needed;
      }
    }
  }

  if (shift <= 0) return result;
  for (const id of downstreamIds) {
    const p = positions[id];
    if (!p) continue;
    result[id] =
      direction === "LR"
        ? { x: Math.round(p.x + shift), y: Math.round(p.y) }
        : { x: Math.round(p.x), y: Math.round(p.y + shift) };
  }
  return result;
}

/** 在期望位置附近寻找不与已有节点重叠的空位（用于视口中心新增节点）。 */
export function findOpenNodePosition(
  desired: Point,
  size: { width: number; height: number },
  existing: NodeRect[],
  step = 40
): Point {
  const collides = (x: number, y: number): boolean =>
    existing.some(
      (r) =>
        x < r.x + r.width + 16 &&
        x + size.width + 16 > r.x &&
        y < r.y + r.height + 16 &&
        y + size.height + 16 > r.y
    );

  const startX = Math.round(desired.x);
  const startY = Math.round(desired.y);
  if (!collides(startX, startY)) {
    return { x: startX, y: startY };
  }
  for (let i = 1; i <= 20; i++) {
    const cx = startX + i * step;
    const cy = startY + i * step;
    if (!collides(cx, cy)) return { x: cx, y: cy };
  }
  return { x: startX + step, y: startY + step };
}
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cd apps/desktop && bun test tests/snapGuides.test.ts tests/layoutOps.test.ts`
Expected: PASS（7 个用例全部通过）。

- [ ] **Step 5: 提交**

```bash
git add apps/desktop/src/components/studio/canvas/snapGuides.ts apps/desktop/src/components/studio/canvas/layoutOps.ts apps/desktop/tests/snapGuides.test.ts apps/desktop/tests/layoutOps.test.ts
git commit -m "feat(studio): 新增智能对齐参考线与多选对齐、分布、下游避让算法"
```

---

### Task 5: 统一 Undo/Redo Hook、悬浮控制 UI 与 `xyflow.css` 规范化

**Files:**
- Create: `apps/desktop/src/components/studio/canvas/useCanvasHistory.ts`
- Create: `apps/desktop/src/components/studio/canvas/SnapGuidesOverlay.tsx`
- Create: `apps/desktop/src/components/studio/canvas/CanvasFloatingControls.tsx`
- Create: `apps/desktop/src/components/studio/canvas/QuickConnectMenu.tsx`
- Modify: `apps/desktop/src/styles/xyflow.css`（放宽 `.zf-flow-node` `max-width: 420px` + 新增 `LR` 端口布局、参考线、悬浮控制条、多选对齐浮条、快捷菜单、`is-dimmed`/`is-focused` 样式）

**Interfaces:**
- Produces in `useCanvasHistory.ts`:
  - `useCanvasHistory(limit?: number)` 返回 `{ canUndo, canRedo, record, undo, redo, reset }`
- Produces in `SnapGuidesOverlay.tsx`:
  - `SnapGuidesOverlay({ guides: SnapGuide[] })`（内部使用 `<ViewportPortal>`）
- Produces in `CanvasFloatingControls.tsx`:
  - `CanvasFloatingControls({ direction, onChangeDirection, interactMode, onChangeInteractMode, gridSnap, onToggleGridSnap, zoomPercent, onResetZoom, onFitView, selectedCount, readOnly, onAlign, onDistribute })`
- Produces in `QuickConnectMenu.tsx`:
  - `QuickConnectMenu({ open, screenX, screenY, onCreateTask, onCreateSubflow, onClose })`

- [ ] **Step 1: 创建 `useCanvasHistory.ts`**

```ts
import { useCallback, useRef, useState } from "react";
import type { CanvasHistorySnapshot } from "./types";

function cloneSnapshot(s: CanvasHistorySnapshot): CanvasHistorySnapshot {
  const positions: CanvasHistorySnapshot["positions"] = {};
  for (const [k, p] of Object.entries(s.positions)) {
    positions[k] = { x: p.x, y: p.y };
  }
  const edgeRoutes: CanvasHistorySnapshot["edgeRoutes"] = {};
  for (const [k, r] of Object.entries(s.edgeRoutes)) {
    edgeRoutes[k] = {
      points: r.points.map((pt) => ({ x: pt.x, y: pt.y })),
      ...(r.labelPos ? { labelPos: { x: r.labelPos.x, y: r.labelPos.y } } : {}),
    };
  }
  return {
    yaml: s.yaml,
    direction: s.direction,
    positions,
    edgeRoutes,
  };
}

/** 统一管理画布 YAML + 节点坐标 + 方向 + 边路由的 Undo/Redo 栈。 */
export function useCanvasHistory(limit = 50) {
  const [undoStack, setUndoStack] = useState<CanvasHistorySnapshot[]>([]);
  const [redoStack, setRedoStack] = useState<CanvasHistorySnapshot[]>([]);
  const lastMergeAtRef = useRef<number>(0);

  const record = useCallback(
    (prevSnapshot: CanvasHistorySnapshot, mergeWindowMs = 0) => {
      const now = Date.now();
      const shouldMerge =
        mergeWindowMs > 0 && now - lastMergeAtRef.current < mergeWindowMs;
      lastMergeAtRef.current = now;
      if (shouldMerge) {
        setRedoStack([]);
        return;
      }
      setUndoStack((s) => [...s.slice(-(limit - 1)), cloneSnapshot(prevSnapshot)]);
      setRedoStack([]);
    },
    [limit]
  );

  const undo = useCallback(
    (currentSnapshot: CanvasHistorySnapshot): CanvasHistorySnapshot | null => {
      let target: CanvasHistorySnapshot | null = null;
      setUndoStack((prev) => {
        if (prev.length === 0) return prev;
        target = prev[prev.length - 1];
        setRedoStack((r) => [...r.slice(-(limit - 1)), cloneSnapshot(currentSnapshot)]);
        return prev.slice(0, -1);
      });
      return target;
    },
    [limit]
  );

  const redo = useCallback(
    (currentSnapshot: CanvasHistorySnapshot): CanvasHistorySnapshot | null => {
      let target: CanvasHistorySnapshot | null = null;
      setRedoStack((prev) => {
        if (prev.length === 0) return prev;
        target = prev[prev.length - 1];
        setUndoStack((u) => [...u.slice(-(limit - 1)), cloneSnapshot(currentSnapshot)]);
        return prev.slice(0, -1);
      });
      return target;
    },
    [limit]
  );

  const reset = useCallback(() => {
    setUndoStack([]);
    setRedoStack([]);
    lastMergeAtRef.current = 0;
  }, []);

  return {
    canUndo: undoStack.length > 0,
    canRedo: redoStack.length > 0,
    record,
    undo,
    redo,
    reset,
  };
}
```

- [ ] **Step 2: 创建 `SnapGuidesOverlay.tsx`、`CanvasFloatingControls.tsx` 与 `QuickConnectMenu.tsx`**

`SnapGuidesOverlay.tsx`:

```tsx
import { ViewportPortal } from "@xyflow/react";
import type { SnapGuide } from "./types";

interface Props {
  guides: SnapGuide[];
}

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
```

`CanvasFloatingControls.tsx`:

```tsx
import {
  AlignCenterHorizontal,
  AlignCenterVertical,
  AlignEndHorizontal,
  AlignEndVertical,
  AlignHorizontalDistributeCenter,
  AlignStartHorizontal,
  AlignStartVertical,
  AlignVerticalDistributeCenter,
  ArrowDown,
  ArrowRight,
  Grid3X3,
  Hand,
  Maximize2,
  MousePointer2,
} from "lucide-react";
import { Button } from "../../ui";
import type { AlignMode, DistributeAxis, LayoutDirection } from "./types";

interface Props {
  direction: LayoutDirection;
  onChangeDirection: (dir: LayoutDirection) => void;
  interactMode?: "pan" | "select";
  onChangeInteractMode?: (mode: "pan" | "select") => void;
  gridSnap?: boolean;
  onToggleGridSnap?: () => void;
  zoomPercent: number;
  onResetZoom: () => void;
  onFitView: () => void;
  selectedCount?: number;
  readOnly?: boolean;
  onAlign?: (mode: AlignMode) => void;
  onDistribute?: (axis: DistributeAxis) => void;
  showEditTools?: boolean;
}

export function CanvasFloatingControls({
  direction,
  onChangeDirection,
  interactMode = "pan",
  onChangeInteractMode,
  gridSnap = false,
  onToggleGridSnap,
  zoomPercent,
  onResetZoom,
  onFitView,
  selectedCount = 0,
  readOnly = false,
  onAlign,
  onDistribute,
  showEditTools = true,
}: Props) {
  return (
    <>
      <div className="zf-canvas-hud-bar nodrag nopan" role="toolbar" aria-label="画布视图控制">
        {showEditTools && onChangeInteractMode && (
          <>
            <Button
              variant={interactMode === "pan" ? "secondary" : "ghost"}
              size="icon"
              title="抓手平移模式"
              aria-label="抓手平移模式"
              onClick={() => onChangeInteractMode("pan")}
            >
              <Hand size={13} strokeWidth={1.5} />
            </Button>
            <Button
              variant={interactMode === "select" ? "secondary" : "ghost"}
              size="icon"
              title="框选模式（也可按住 Shift 拖动框选）"
              aria-label="框选模式"
              onClick={() => onChangeInteractMode("select")}
            >
              <MousePointer2 size={13} strokeWidth={1.5} />
            </Button>
            <span className="zf-canvas-hud-sep" aria-hidden="true" />
          </>
        )}

        <Button
          variant="ghost"
          size="xs"
          title={direction === "TB" ? "切换为从左到右布局（LR）" : "切换为从上到下布局（TB）"}
          aria-label="切换布局方向"
          onClick={() => onChangeDirection(direction === "TB" ? "LR" : "TB")}
        >
          {direction === "TB" ? (
            <>
              <ArrowDown size={12} strokeWidth={1.5} /> 竖向
            </>
          ) : (
            <>
              <ArrowRight size={12} strokeWidth={1.5} /> 横向
            </>
          )}
        </Button>

        {showEditTools && onToggleGridSnap && (
          <Button
            variant={gridSnap ? "secondary" : "ghost"}
            size="icon"
            title={gridSnap ? "关闭 8px 网格吸附" : "开启 8px 网格吸附"}
            aria-label="切换网格吸附"
            onClick={onToggleGridSnap}
          >
            <Grid3X3 size={13} strokeWidth={1.5} />
          </Button>
        )}

        <span className="zf-canvas-hud-sep" aria-hidden="true" />

        <button
          type="button"
          className="zf-canvas-zoom-btn zf-tabular"
          title="点击重置缩放为 100%"
          aria-label={`当前缩放 ${zoomPercent}%，点击重置为 100%`}
          onClick={onResetZoom}
        >
          {zoomPercent}%
        </button>

        <Button
          variant="ghost"
          size="icon"
          title="适配视图 (F)"
          aria-label="适配视图"
          onClick={onFitView}
        >
          <Maximize2 size={12} strokeWidth={1.5} />
        </Button>
      </div>

      {showEditTools && !readOnly && selectedCount >= 2 && onAlign && onDistribute && (
        <div className="zf-canvas-align-bar nodrag nopan" role="toolbar" aria-label="多选对齐与分布">
          <span className="zf-canvas-align-count zf-tabular">{selectedCount} 项</span>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            title="左对齐"
            aria-label="左对齐"
            onClick={() => onAlign("left")}
          >
            <AlignStartVertical size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="水平居中"
            aria-label="水平居中"
            onClick={() => onAlign("centerX")}
          >
            <AlignCenterVertical size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="右对齐"
            aria-label="右对齐"
            onClick={() => onAlign("right")}
          >
            <AlignEndVertical size={13} strokeWidth={1.5} />
          </Button>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            title="顶对齐"
            aria-label="顶对齐"
            onClick={() => onAlign("top")}
          >
            <AlignStartHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="垂直居中"
            aria-label="垂直居中"
            onClick={() => onAlign("centerY")}
          >
            <AlignCenterHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="底对齐"
            aria-label="底对齐"
            onClick={() => onAlign("bottom")}
          >
            <AlignEndHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            disabled={selectedCount < 3}
            title="水平等距分布（至少选中 3 个节点）"
            aria-label="水平等距分布"
            onClick={() => onDistribute("horizontal")}
          >
            <AlignHorizontalDistributeCenter size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            disabled={selectedCount < 3}
            title="垂直等距分布（至少选中 3 个节点）"
            aria-label="垂直等距分布"
            onClick={() => onDistribute("vertical")}
          >
            <AlignVerticalDistributeCenter size={13} strokeWidth={1.5} />
          </Button>
        </div>
      )}
    </>
  );
}
```

`QuickConnectMenu.tsx`:

```tsx
import { useEffect, useRef } from "react";
import { FolderTree, Plus } from "lucide-react";

interface Props {
  open: boolean;
  screenX: number;
  screenY: number;
  onCreateTask: () => void;
  onCreateSubflow: () => void;
  onClose: () => void;
}

export function QuickConnectMenu({
  open,
  screenX,
  screenY,
  onCreateTask,
  onCreateSubflow,
  onClose,
}: Props) {
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      ref={menuRef}
      className="zf-quick-connect-menu nodrag nopan"
      style={{ left: screenX, top: screenY }}
      role="menu"
      aria-label="快捷创建并连接节点"
    >
      <div className="zf-quick-connect-title">创建并连接</div>
      <button type="button" className="zf-quick-connect-item" role="menuitem" onClick={onCreateTask}>
        <Plus size={13} strokeWidth={1.5} />
        <span>任务节点</span>
      </button>
      <button type="button" className="zf-quick-connect-item" role="menuitem" onClick={onCreateSubflow}>
        <FolderTree size={13} strokeWidth={1.5} />
        <span>子工作流节点</span>
      </button>
    </div>
  );
}
```

- [ ] **Step 3: 更新 `apps/desktop/src/styles/xyflow.css`**

1. 将 `.zf-flow-node` 的 `max-width: 300px;` 放宽为 `max-width: 420px;`；
2. 调整 `.zf-studio-edge-insert-btn` 默认 `opacity: 0; pointer-events: none;`，仅在 `.zf-studio-edge-overlay:hover` / `.is-visible` / `:focus-visible` 时变为 `opacity: 1; pointer-events: all;`；
3. 在文件末尾追加以下样式（全部使用 `--zf-*` Token）：

```css
/* ==========================================================================
   Canvas LR Direction, Smart Snap Guides, HUD, Align Bar & Focus Highlight
   ========================================================================== */

.zf-flow-node.is-dir-lr {
  flex-direction: row;
  align-items: stretch;
  min-width: 240px;
}

.zf-flow-node.is-dir-lr .zf-flow-node-body {
  flex: 1 1 auto;
  min-width: 0;
}

.zf-flow-node.is-dir-lr .zf-studio-ports-row {
  flex-direction: column;
  justify-content: center;
  gap: 2px;
  padding: 6px 0 6px 6px;
  border-top: none;
  border-left: 1px dashed var(--zf-border-subtle);
  flex-shrink: 0;
}

.zf-flow-node.is-dir-lr .zf-studio-port-item {
  justify-content: flex-end;
  padding: 4px 12px 4px 6px;
}

.zf-studio-canvas .zf-flow-node.is-dir-lr > .react-flow__handle-left,
.zf-topo-canvas .zf-flow-node.is-dir-lr > .react-flow__handle-left,
.zf-studio-canvas .zf-studio-control-node.is-dir-lr > .react-flow__handle-left,
.zf-topo-canvas .zf-topo-control-node.is-dir-lr > .react-flow__handle-left {
  left: -1px;
  top: 50%;
}

.zf-studio-canvas .zf-studio-control-node.is-dir-lr > .react-flow__handle-right,
.zf-topo-canvas .zf-topo-control-node.is-dir-lr > .react-flow__handle-right,
.zf-studio-canvas .zf-flow-node.is-dir-lr .zf-studio-port-item > .react-flow__handle-right,
.zf-topo-canvas .zf-flow-node.is-dir-lr .zf-studio-port-item > .react-flow__handle-right {
  right: -1px;
  left: auto;
  top: 50%;
}

.zf-snap-guides-layer {
  position: absolute;
  inset: 0;
  pointer-events: none;
  z-index: 12;
}

.zf-snap-guide {
  position: absolute;
  pointer-events: none;
}

.zf-snap-guide.is-vertical {
  top: -10000px;
  bottom: -10000px;
  width: 0;
  border-left: 1px dashed var(--zf-accent);
}

.zf-snap-guide.is-horizontal {
  left: -10000px;
  right: -10000px;
  height: 0;
  border-top: 1px dashed var(--zf-accent);
}

.zf-canvas-hud-bar {
  position: absolute;
  left: 56px;
  bottom: 15px;
  z-index: 7;
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 3px 4px;
  border-radius: var(--zf-radius-md);
  border: 1px solid var(--zf-border-default);
  background: var(--zf-bg-surface);
  box-shadow: var(--zf-shadow-md);
}

.zf-canvas-hud-sep {
  width: 1px;
  height: 16px;
  margin: 0 2px;
  background: var(--zf-border-subtle);
}

.zf-canvas-zoom-btn {
  min-width: 44px;
  height: 24px;
  padding: 0 6px;
  border: none;
  border-radius: var(--zf-radius-xs);
  background: transparent;
  color: var(--zf-text-secondary);
  font-size: var(--zf-text-2xs);
  font-weight: 500;
  cursor: pointer;
  transition: background-color var(--zf-duration-fast) var(--zf-ease),
    color var(--zf-duration-fast) var(--zf-ease);
}

.zf-canvas-zoom-btn:hover {
  background: var(--zf-bg-elevated);
  color: var(--zf-text-primary);
}

.zf-canvas-align-bar {
  position: absolute;
  left: 50%;
  bottom: 15px;
  transform: translateX(-50%);
  z-index: 8;
  display: inline-flex;
  align-items: center;
  gap: 2px;
  padding: 4px 6px;
  border-radius: var(--zf-radius-md);
  border: 1px solid var(--zf-border-default);
  background: var(--zf-bg-elevated);
  box-shadow: var(--zf-shadow-lg);
}

.zf-canvas-align-count {
  padding: 0 6px;
  font-size: var(--zf-text-2xs);
  font-weight: 500;
  color: var(--zf-text-secondary);
  white-space: nowrap;
}

.zf-quick-connect-menu {
  position: fixed;
  z-index: var(--zf-z-popover);
  min-width: 168px;
  padding: 4px;
  border-radius: var(--zf-radius-md);
  border: 1px solid var(--zf-border-default);
  background: var(--zf-bg-elevated);
  box-shadow: var(--zf-shadow-lg);
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.zf-quick-connect-title {
  padding: 4px 8px;
  font-size: var(--zf-text-2xs);
  font-weight: 500;
  color: var(--zf-text-muted);
}

.zf-quick-connect-item {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  height: 28px;
  padding: 0 8px;
  border: none;
  border-radius: var(--zf-radius-xs);
  background: transparent;
  color: var(--zf-text-primary);
  font-size: var(--zf-text-xs);
  font-weight: 500;
  cursor: pointer;
  transition: background-color var(--zf-duration-fast) var(--zf-ease);
}

.zf-quick-connect-item:hover {
  background: var(--zf-bg-hover);
}

/* 悬停/选中焦点链路高亮与弱化 */
.react-flow__node.is-dimmed,
.react-flow__edge.is-dimmed {
  opacity: 0.28;
  transition: opacity var(--zf-duration-fast) var(--zf-ease);
}

.react-flow__edge.is-focused .react-flow__edge-path {
  stroke-width: 2.4;
}

.zf-studio-edge-overlay.is-dimmed {
  opacity: 0.22;
}
```

- [ ] **Step 4: 类型检查确认无误**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors。

- [ ] **Step 5: 提交**

```bash
git add apps/desktop/src/components/studio/canvas/useCanvasHistory.ts apps/desktop/src/components/studio/canvas/SnapGuidesOverlay.tsx apps/desktop/src/components/studio/canvas/CanvasFloatingControls.tsx apps/desktop/src/components/studio/canvas/QuickConnectMenu.tsx apps/desktop/src/styles/xyflow.css
git commit -m "feat(studio): 新增统一历史 Hook、对齐参考线、悬浮控制条与快捷建节点菜单"
```

---

### Task 6: 升级节点与连线组件（`StudioFlowNode`、`FlowTopologyNode`、`CompoundGroupNode`、`StudioFlowEdge`）

**Files:**
- Modify: `apps/desktop/src/components/studio/StudioFlowNode.tsx`
- Modify: `apps/desktop/src/components/flow/FlowTopologyNode.tsx`
- Modify: `apps/desktop/src/components/flow/CompoundGroupNode.tsx`
- Modify: `apps/desktop/src/components/studio/StudioFlowEdge.tsx`

**Interfaces:**
- Consumes: `LayoutDirection`, `Point` from `./canvas/types`; `buildRoundedOrthogonalPath`, `buildFallbackEdgeRoute`, `midpointOfPolyline` from `./canvas/edgeRouter`
- Produces:
  - 节点 `data` 新增可选 `layoutDirection?: LayoutDirection`（默认 `"TB"`）
  - 边 `data` 新增可选 `direction?: LayoutDirection`, `routePoints?: Point[]`, `labelPos?: Point`, `laneIndex?: number`, `selfLoopIndex?: number`, `dimmed?: boolean`, `focused?: boolean`, `obstacles?: NodeRect[]`

- [ ] **Step 1: 为 `StudioFlowNode.tsx`、`FlowTopologyNode.tsx`、`CompoundGroupNode.tsx` 添加 `layoutDirection`**

在三者各自 `Data` 接口中增加：
```ts
layoutDirection?: LayoutDirection;
```
在渲染时：
- `const dir = data.layoutDirection ?? "TB";`
- `const inPos = dir === "LR" ? Position.Left : Position.Top;`
- `const outPos = dir === "LR" ? Position.Right : Position.Bottom;`
- 将 `dir` 加入 `useEffect` 的 `updateNodeInternals(id)` 依赖数组，确保切换方向后 React Flow 立刻重算 Handle 坐标！
- 在卡片根 `className` 上追加 `dir === "LR" ? "is-dir-lr" : ""`。

- [ ] **Step 2: 升级 `StudioFlowEdge.tsx` 接入三级路由**

更新 `StudioFlowEdgeData` 并改写渲染逻辑：
1. 优先判断 `Array.isArray(data?.routePoints) && data.routePoints.length >= 2` → 用 `buildRoundedOrthogonalPath(data.routePoints, 10)`；
2. 否则从 `useInternalNode(source)` / `useInternalNode(target)` 与 `data?.obstacles` 构造 `buildFallbackEdgeRoute(...)`（使用 `data?.laneIndex ?? 0`、`data?.selfLoopIndex ?? 0`、`direction`），再用 `buildRoundedOrthogonalPath(route.points, 10)`；
3. 标签位置优先取 `data?.labelPos`，否则取 `route?.labelPos ?? midpointOfPolyline(points)`；
4. `+` 插入按钮允许在非 `error` 边（含长边与跨层边）hover 或选中时出现（`is-visible` 控制），并给 `.zf-studio-edge-overlay` 追加 `data?.dimmed ? "is-dimmed" : ""`。

- [ ] **Step 3: 类型检查与构建验证**

Run: `cd apps/desktop && npx tsc --noEmit && bun test`
Expected: 0 errors，全部单测通过。

- [ ] **Step 4: 提交**

```bash
git add apps/desktop/src/components/studio/StudioFlowNode.tsx apps/desktop/src/components/flow/FlowTopologyNode.tsx apps/desktop/src/components/flow/CompoundGroupNode.tsx apps/desktop/src/components/studio/StudioFlowEdge.tsx
git commit -m "feat(studio): 节点支持 TB/LR 方向切换且边组件接入三级正交避障路由"
```

---

### Task 7: `WorkflowStudioView.tsx` 全面接入 ELK 与 draw.io 式编辑体验

**Files:**
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx`

- [ ] **Step 1: 接入布局状态与持久化（`direction` + `edgeRoutesRef` + `useCanvasHistory`）**

- 新增 `direction` state（默认 `"TB"`，从 `parseLayoutJson` 载入）；
- 新增 `edgeRoutesRef = useRef<Record<string, EdgeRoute>>({})`；
- 用 `useCanvasHistory(50)` 替换原有的 `undoStack` / `redoStack` 双数组，提供 `captureSnapshot()` / `applySnapshot()`；
- 在 `doLoadEntry`、`handlePublish`、`serializeLayoutSignature` 中统一使用 `parseLayoutJson` / `serializeLayoutJson`；
- `isDirty` 同时响应 `direction` 与节点坐标变化。

- [ ] **Step 2: 接入 ELK 异步自动布局（含过期请求号丢弃与真实 `measured` 尺寸）**

- 新增 `runElkAutoLayout(nextDir?: LayoutDirection)`：收集当前作用域 `nodes` 的 `measured` 尺寸，调用 `computeElkLayout()`，用递增 `layoutReqIdRef` 丢弃过期结果，更新 `positionsRef`、`edgeRoutesRef`、`direction`、`layoutSig` 并 `scheduleFitView(220)`；
- 在首次载入无保存布局或 Copilot `replace/apply` 后先用同步 `computeStudioLayout` 瞬时落位，拿到 `measured` 后触发 `runElkAutoLayout`；
- 绑定 `CanvasFloatingControls` 的 `onChangeDirection`：只读模式仅切换本地视图方向且不标脏；可编辑模式记录历史并重跑 `runElkAutoLayout(nextDir)`。

- [ ] **Step 3: 接入智能参考线、网格吸附、拖拽入 Undo**

- 新增 `snapGuides` state、`gridSnap` state（持久化 `localStorage` key `zf.studio.gridSnap`）、`interactMode` state（`"pan" | "select"`）；
- `onNodeDragStart` 记录 `dragStartSnapshotRef`；
- `onNodeDrag` 仅在单节点拖动且非只读时调用 `computeSnapPosition(...)` 更新节点位置与 `snapGuides`（多节点拖动直接清空参考线）；
- `onNodeDragStop` 清空 `snapGuides`、清除受影响边的旧 `edgeRoutes`、比较与 `dragStartSnapshotRef` 是否产生位移，有变化才 `history.record(dragStartSnapshotRef.current)` 并刷新 `layoutSig`；
- `<ReactFlow>` 挂载 `<SnapGuidesOverlay guides={snapGuides} />`，按 `interactMode` 配置 `panOnDrag={interactMode === "pan"}`、`selectionOnDrag={interactMode === "select"}`、`selectionMode={SelectionMode.Partial}`、`multiSelectionKeyCode={["Shift", "Meta", "Control"]}`。

- [ ] **Step 4: 接入多选批量对齐/分布、复制/粘贴/克隆、方向键微调**

- 选中节点 ≥ 2 时显示 `CanvasFloatingControls` 对齐浮条；`handleAlign(mode)` / `handleDistribute(axis)` 调用 `alignNodeRects` / `distributeNodeRects`，清空相关边 `edgeRoutes` 并入 Undo；
- 实现 `clipboardRef` + `handleCopyNodes` / `handlePasteNodes` / `handleDuplicateNodes`（过滤 `start`/`end`，重生成唯一 ID 并保留选中节点之间的内部边）；
- 全局键盘监听新增 `studioCopy` / `studioPaste` / `studioDuplicate` / `studioFitView` / 单键 `F` / `Arrow*`（`4px` 或 `Shift+16px`，合并窗口 `400ms`）；在输入框内或存在文本选区时不劫持复制粘贴。

- [ ] **Step 5: 接入端点重连（`onReconnect`）、拖线空白处快捷建节点（`onConnectEnd`）、插节点下游推开与视口中心落位**

- `<ReactFlow>` 启用 `edgesReconnectable={!isCurrentBuiltin}` 并挂载 `onReconnect`（复用 `onConnect` 的非法边拦截与防重）；
- 挂载 `onConnectStart` / `onConnectEnd`：仅当松手目标为 `.react-flow__pane` 时打开 `<QuickConnectMenu>`，点击「任务节点 / 子工作流」后在 `screenToFlowPosition` 创建节点并自动连接；
- `insertNodeOnEdge` 插入新节点后调用 `pushDownstreamPositions` 自动推开下游节点，并清除受影响边 `edgeRoutes`；
- `addNode` 改用 `screenToFlowPosition` 视口中心 + `findOpenNodePosition` 避让已有节点。

- [ ] **Step 6: 接入实时多轨回边分轨、标签避让与 1 跳悬停链路高亮**

- 同步 `edges` 时先计算 `assignBackEdgeLanes`、自环 `selfLoopIndex`、`obstacles`、再调用 `resolveEdgeLabelPositions` 计算防碰撞 `labelPos`；
- 监听 `onNodeMouseEnter` / `onNodeMouseLeave` / `onEdgeMouseEnter` / `onEdgeMouseLeave`（拖拽期间不触发），结合 `computeFocusSets` 给无关节点/边加 `className: "is-dimmed"`，相关边加 `"is-focused"`；
- 挂载 `onMove` / `onMoveEnd` 实时更新 `zoomPercent`。

- [ ] **Step 7: 类型检查与构建验证**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
Expected: 0 errors。

- [ ] **Step 8: 提交**

```bash
git add apps/desktop/src/views/WorkflowStudioView.tsx
git commit -m "feat(studio): 接入 ELK 布局、智能参考线、统一历史与 draw.io 式编辑交互"
```

---

### Task 8: 运行拓扑、市场预览与动态计划画布接入 + 全量验收

**Files:**
- Modify: `apps/desktop/src/components/flow/FlowTopologyGraph.tsx`
- Modify: `apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx`
- Modify: `apps/desktop/src/components/flow/GhostPlanGateEditor.tsx`

- [ ] **Step 1: `FlowTopologyGraph.tsx` 接入两阶段 ELK 复合子图布局、TB/LR 切换与链路高亮**

- 新增 `layoutDirection` state（默认 `"TB"`，仅视图态切换不改运行态后端）；
- 对已展开的复合子容器先跑 `computeElkLayout` 得精确包围盒，再作为 `measuredSizes` 传给外层 `computeElkLayout`；等待期间用现有 `computeStudioLayout` 瞬时占位；
- 边构造阶段接入 `assignBackEdgeLanes`、`resolveEdgeLabelPositions` 与 `computeFocusSets` 悬停链路高亮；
- 右下角/左下角集成轻量 `<CanvasFloatingControls showEditTools={false} ... />`（仅方向切换 + 缩放 HUD + Fit View）。

- [ ] **Step 2: `WorkflowPreviewCanvas.tsx` 接入 ELK 布局、`direction`/`edgeRoutes` 读取与链路高亮**

- 扩展可选 prop `layoutDirection?: LayoutDirection` 与 `layoutEdgeRoutes?: Record<string, EdgeRoute>`（在 `MarketView.tsx` 若读取了 `layoutJson` 可直接用 `parseLayoutJson` 透传）；
- 缺少已保存布局时调用 `computeElkLayout` 自动排布并渲染正交避障路径；
- 集成 `<CanvasFloatingControls showEditTools={false} ... />` 与 1 跳悬停链路高亮。

- [ ] **Step 3: `GhostPlanGateEditor.tsx` 接入 `elkLayout` 替代简易重叠排布**

- 同步 `tasks` 时先用 `computeStudioLayout` 瞬时占位，随后用 `computeElkLayout` 计算无重叠节点坐标并更新（含请求号防竞态）。

- [ ] **Step 4: 全量自动化校验**

Run: `cd apps/desktop && bun test && npx tsc --noEmit && npm run build`
Expected: 所有单元测试 PASS，`tsc --noEmit` 0 errors，`vite build` 成功。

- [ ] **Step 5: 浏览器实景验收（`http://localhost:1420`）**

使用 dev server 或浏览器子代理核查：
1. 暗色与亮色双模式下，编排工坊 / 运行拓扑 / 市场预览三处画布对比度清晰，无硬编码色值、无 `< 11px` 字号、无 `transition: all`；
2. 复杂工作流（含多出口分诊、并行分支、跨层长边、多条回边、自环）在 `TB` 与 `LR` 双方向下节点零重叠、回边分轨清晰、标签无压盖；
3. 验证拖拽对齐参考线、网格吸附开关、拖动后 `Cmd/Ctrl+Z` 撤销、框选多选对齐/分布、连线端点重连、拖线空白处快捷建节点、插节点自动推开下游、复制/粘贴/克隆、方向键微调、悬停链路高亮、缩放百分比 HUD；
4. 控制台无未捕获 JS / React 错误。

- [ ] **Step 6: 提交**

```bash
git add apps/desktop/src/components/flow/FlowTopologyGraph.tsx apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx apps/desktop/src/components/flow/GhostPlanGateEditor.tsx
git commit -m "feat(canvas): 统一运行拓扑、市场预览与计划画布接入 ELK 正交布局与链路高亮"
```

---

## Self-Review Checklist

- **Spec 覆盖率**：
  - `elkjs` 动态加载单例、TB/LR、端口固定、真实尺寸、复合子图两阶段 → Task 1, 3, 7, 8 ✅
  - 三级连线路由、自环专用回路、回边多轨分轨、前向避障、标签防碰撞、`+` hover 显现、1 跳链路高亮 → Task 2, 6, 7, 8 ✅
  - 放宽 `.zf-flow-node` `max-width: 420px` → Task 1, 5 ✅
  - 智能参考线、8px 网格吸附、统一 50 步 Undo/Redo → Task 4, 5, 7 ✅
  - 框选多选批量对齐/分布、复制/粘贴/克隆、方向键微调、端点重连、拖线空白处建节点、插节点推开下游、视口中心新增、缩放 HUD → Task 4, 5, 7 ✅
  - `.zf.layout.json` 向后兼容、零后端改动 → Task 1, 7, 8 ✅
- **占位符检查**：无 TBD / TODO / 空代码段。
- **类型一致性**：`LayoutDirection`, `Point`, `NodeRect`, `EdgeRoute`, `SnapGuide`, `AlignMode`, `DistributeAxis`, `LayoutJsonV1`, `CanvasHistorySnapshot` 在所有任务中完全一致。

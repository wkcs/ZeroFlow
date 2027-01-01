# ZeroFlow 桌面端 Kettu 圆角风 UI 重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 参考 Kettu 桌面端设计语言并遵循 `unslop` 规范，将 ZeroFlow 重构为无顶部菜单栏、无全局横贯顶栏的「底座 + 独立圆角 Sheet」架构，工作流连线升级为平滑曲线与轻盈圆角端头，设置改为独立居中弹窗且设置/资产中心/运维与度量全面采用纵向分类标签页。

**Architecture:** 先建立新一代嵌套圆角设计令牌、Portal 弹窗栈、跨平台窗口控制原语与 `<Sheet>`/`<SheetHeader>`/`<SheetSplitResizer>` 容器，以及全局共享的工作流平滑曲线路由与 SVG 端头标记；随后独立交付 `SettingsModal`、资产中心与运维与度量的纵向导航改造，并将所有剩余视图从 `<TitlebarPortal>` 迁移至独立 `<Sheet>`；最后在 `App.tsx` 中一次性切换新外壳、下线旧顶栏与菜单栏组件，完成类型检查、单测、Rust 编译检查及亮/暗双模式浏览器实景验收。

**Tech Stack:** React 19 + TypeScript + Vite 6 + CSS Design Tokens (`tokens.css`/`primitives.css`/`layout.css`/`xyflow.css`) + `@xyflow/react` + `lucide-react` + Tauri v2 (`window_chrome.rs`) + `bun:test`.

## Global Constraints

- 所有对话、文档与新增/修改的代码注释必须使用**中文**。
- React Hooks 铁律：严禁在任何提前 `return` 之后调用 Hook。
- 全站禁止 `< 11px` 字号、禁止新增硬编码色值或阴影（统一使用 `--zf-*` CSS 变量）、禁止 `transition: all`（必须显式声明属性并统一 `cubic-bezier(0.22, 1, 0.36, 1)`）、禁止斜体与全大写宽字距标签。
- 强调按钮必须配对 `background: var(--zf-accent)` 与 `color: var(--zf-accent-fg)`；纯图标按钮必须同时提供 `title` 与 `aria-label`。
- 严格遵循 `4px` 间距栅格（控件内部允许 `2px` 微调）与嵌套圆角阶梯（`xs: 6px` / `sm: 8px` / `md: 10px` / `lg: 14px` / `sheet: 16px` / `modal: 18px`）。
- 禁止主动执行 `git push`；每个任务结束前均运行 `bun test`（如有）与 `cd apps/desktop && npx tsc --noEmit` 验证，再做独立小步提交。
- 设计规格真相源：`docs/superpowers/specs/2027-01-01-zeroflow-kettu-rounded-ui-design.md`。

---

## File Structure Map

### 新增文件
- `apps/desktop/src/components/ui/modalStack.ts`：顶层弹窗 `Escape` 栈管理（保障嵌套子 Modal 逐层关闭）。
- `apps/desktop/src/components/ui/WindowChrome.tsx`：`useWindowDragHandlers` 拖拽钩子与 Windows/Linux 极简 `<WindowControls />`。
- `apps/desktop/src/components/ui/Sheet.tsx`：`<Sheet>`、`<SheetHeader>`（含 `reserveWindowControls` 与侧栏展开槽）与 `<SheetSplitResizer>`（`8px` 透明缝隙 + 悬停圆角握把）。
- `apps/desktop/src/components/studio/FlowEdgeMarkerDefs.tsx`：全局顶层常驻零尺寸 `<svg><defs>` 主题感知 `8×8px` 圆角微弧开放 V 尖端头及 `resolveFlowEdgeMarkerId`。
- `apps/desktop/src/utils/settingsFilter.ts`：设置弹窗左侧分类搜索过滤纯函数（支持中英文标题与关键词）。
- `apps/desktop/src/components/SettingsModal.tsx`：独立居中 `18px` 圆角设置弹窗（左 `220px` 纵向分类栏 + 搜索 + 底部辅助入口，右独立滚动详情区）。
- `apps/desktop/tests/modalStack.test.ts`：弹窗 `Escape` 栈单元测试。
- `apps/desktop/tests/settingsFilter.test.ts`：设置分类过滤单元测试。

### 删除文件（Task 6 统一清理）
- `apps/desktop/src/components/TitlebarMenuBar.tsx`
- `apps/desktop/src/components/WindowTitleBar.tsx`
- `apps/desktop/src/components/ui/TitlebarSlot.tsx`

### 核心改造文件
- 样式与令牌：`apps/desktop/src/styles/tokens.css`、`apps/desktop/src/styles/primitives.css`、`apps/desktop/src/styles/layout.css`、`apps/desktop/src/styles/xyflow.css`
- UI 原语：`apps/desktop/src/components/ui/Modal.tsx`、`apps/desktop/src/components/ui/Tabs.tsx`、`apps/desktop/src/components/ui/index.ts`
- 工作流曲线与画布：`apps/desktop/src/components/studio/canvas/edgeRouter.ts`、`apps/desktop/src/components/studio/StudioFlowEdge.tsx`、`apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx`、`apps/desktop/src/components/flow/FlowTopologyGraph.tsx`、`apps/desktop/src/components/flow/GhostPlanGateEditor.tsx`、`apps/desktop/tests/edgeRouter.test.ts`
- 设置与视图：`apps/desktop/src/views/SettingsView.tsx`、`apps/desktop/src/views/MarketView.tsx`、`apps/desktop/src/views/OpsConsoleView.tsx`、`apps/desktop/src/views/ControlTowerView.tsx`、`apps/desktop/src/views/ApprovalCenterView.tsx`、`apps/desktop/src/views/FlowDetailView.tsx`、`apps/desktop/src/views/PlainChatView.tsx`、`apps/desktop/src/views/WorkflowStudioView.tsx`、`apps/desktop/src/views/AssistantsView.tsx`、`apps/desktop/src/components/CommandPalette.tsx`、`apps/desktop/src/App.tsx`
- Tauri 窗口配置与规范：`apps/desktop/src-tauri/src/window_chrome.rs`、`AGENTS.md`

---

### Task 1: 圆角风设计令牌、Portal 弹窗栈、纵向 Tabs 与 Sheet/WindowChrome 基础原语

**Files:**
- Create: `apps/desktop/src/components/ui/modalStack.ts`
- Create: `apps/desktop/src/components/ui/WindowChrome.tsx`
- Create: `apps/desktop/src/components/ui/Sheet.tsx`
- Test: `apps/desktop/tests/modalStack.test.ts`
- Modify: `apps/desktop/src/components/ui/Modal.tsx`
- Modify: `apps/desktop/src/components/ui/Tabs.tsx`
- Modify: `apps/desktop/src/components/ui/index.ts`
- Modify: `apps/desktop/src/styles/tokens.css`
- Modify: `apps/desktop/src/styles/primitives.css`

**Interfaces:**
- Produces:
  - `registerModal(id: symbol): () => void` / `isTopModal(id: symbol): boolean`（`modalStack.ts`）
  - `useWindowDragHandlers()` 与 `WindowControls({ onMaximizedChange?: (maximized: boolean) => void })`（`WindowChrome.tsx`）
  - `Sheet`、`SheetHeader`（props：`left?: ReactNode; right?: ReactNode; title?: ReactNode; subtitle?: ReactNode; reserveWindowControls?: boolean; leadingSlot?: ReactNode; borderless?: boolean; className?: string`）、`SheetSplitResizer`（`Sheet.tsx`）
  - `Tabs` 新增 `orientation?: "horizontal" | "vertical"` 与 `TabItem.group?: string`、`TabItem.description?: string`

- [ ] **Step 1: 编写 `modalStack` 失败单元测试**

创建 `apps/desktop/tests/modalStack.test.ts`：

```ts
import { describe, expect, test } from "bun:test";
import {
  clearModalStackForTest,
  isTopModal,
  registerModal,
} from "../src/components/ui/modalStack";

describe("modalStack", () => {
  test("多层弹窗按后进先出判定顶层，关闭顶层后自动恢复下一层为顶层", () => {
    clearModalStackForTest();
    const settingsId = Symbol("settings");
    const confirmId = Symbol("confirm");

    const unregisterSettings = registerModal(settingsId);
    expect(isTopModal(settingsId)).toBe(true);

    const unregisterConfirm = registerModal(confirmId);
    expect(isTopModal(settingsId)).toBe(false);
    expect(isTopModal(confirmId)).toBe(true);

    unregisterConfirm();
    expect(isTopModal(settingsId)).toBe(true);
    expect(isTopModal(confirmId)).toBe(false);

    unregisterSettings();
    expect(isTopModal(settingsId)).toBe(false);
  });
});
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cd apps/desktop && bun test tests/modalStack.test.ts`
Expected: FAIL（`Cannot find module '../src/components/ui/modalStack'`）。

- [ ] **Step 3: 实现 `modalStack.ts` 并重跑单测通过**

创建 `apps/desktop/src/components/ui/modalStack.ts`：

```ts
/**
 * 轻量全局弹窗栈：
 * 用于协调嵌套弹窗（如设置弹窗内部弹出插件确认弹窗）时的 Escape 键行为，
 * 确保每次按下 Escape 仅关闭最顶层弹窗。
 */
const activeModalStack: symbol[] = [];

/** 注册一个已打开弹窗至栈顶，返回对应的注销函数。 */
export function registerModal(id: symbol): () => void {
  const existingIdx = activeModalStack.indexOf(id);
  if (existingIdx !== -1) {
    activeModalStack.splice(existingIdx, 1);
  }
  activeModalStack.push(id);
  return () => {
    const idx = activeModalStack.indexOf(id);
    if (idx !== -1) {
      activeModalStack.splice(idx, 1);
    }
  };
}

/** 判断指定弹窗当前是否处于弹窗栈最顶层。 */
export function isTopModal(id: symbol): boolean {
  return activeModalStack.length > 0 && activeModalStack[activeModalStack.length - 1] === id;
}

/** 仅供单元测试重置全局栈状态。 */
export function clearModalStackForTest(): void {
  activeModalStack.length = 0;
}
```

Run: `cd apps/desktop && bun test tests/modalStack.test.ts`
Expected: PASS（1 pass, 0 fail）。

- [ ] **Step 4: 升级 `Modal.tsx` 为 Portal 渲染 + 顶层弹窗栈 `Escape` 处理**

修改 `apps/desktop/src/components/ui/Modal.tsx`：
- 使用 `createPortal(..., document.body)` 渲染 `.zf-modal-backdrop`，保障嵌套打开的二级 `<Modal>` 在 DOM 中后挂载并自然叠加在 `SettingsModal` 之上；
- 用 `useRef(Symbol("zf-modal"))` 配合 `registerModal` / `isTopModal`，仅在 `isTopModal(id)` 为 `true` 时响应 `Escape` 关闭。

- [ ] **Step 5: 扩展 `Tabs.tsx` 支持 `orientation="vertical"` 与分组导航**

修改 `apps/desktop/src/components/ui/Tabs.tsx`：
- `TabItem<T>` 增加 `group?: string`；
- `TabsProps<T>` 增加 `orientation?: "horizontal" | "vertical"`（默认 `"horizontal"`）；
- `orientation === "vertical"` 时添加 `aria-orientation="vertical"` 与 `.zf-tabs-vertical`，支持键盘 `ArrowDown` / `ArrowUp` 切换激活项，若项带有 `group` 则按相邻同组渲染轻量分组标题（`.zf-tabs-group-label`）。

- [ ] **Step 6: 创建 `WindowChrome.tsx` 与 `Sheet.tsx` 并导出至 `components/ui/index.ts`**

创建 `apps/desktop/src/components/ui/WindowChrome.tsx`：
- 导出 `useWindowDragHandlers()`：封装非交互区域单击 `getCurrentWindow().startDragging()` 与双击 `toggleMaximize()` 兜底（过滤 `button, a, input, textarea, select, option, [role="button"], [role="tab"], [role="combobox"], [role="listbox"], [role="menuitem"], [role="switch"], [role="checkbox"], [contenteditable="true"], .zf-select-trigger, .zf-seg-item, .zf-studio-switcher-trigger, .zf-browser-tab`）；
- 导出 `WindowControls({ onMaximizedChange })`：仅在 `!isMacOS()` 平台渲染极简最小化/最大化/还原/关闭三键组（`.zf-window-controls-overlay`），订阅 Tauri `onResized` / `onFocusChanged` 保持状态同步。

创建 `apps/desktop/src/components/ui/Sheet.tsx`：
- 导出 `Sheet`（支持 `className`、`style`、`ariaLabel`、`children`）；
- 导出 `SheetHeader`（集成 `data-tauri-drag-region` + `useWindowDragHandlers()`，支持 `leadingSlot`、`left`、`right`、`title`、`subtitle`、`reserveWindowControls`、`borderless`、`className`）；
- 导出 `SheetSplitResizer`（`8px` 透明缝隙 + `role="separator"` + 悬停居中圆角握把 `.zf-sheet-resizer-pill`，支持指针/鼠标拖拽与键盘左右调整）。

在 `apps/desktop/src/components/ui/index.ts` 中导出 `Sheet`、`SheetHeader`、`SheetSplitResizer`、`WindowControls`、`useWindowDragHandlers`、`registerModal`、`isTopModal`。

- [ ] **Step 7: 更新 `tokens.css` 与 `primitives.css` 的圆角风阶梯、色阶与新原语样式**

修改 `apps/desktop/src/styles/tokens.css`：
- 更新圆角令牌：
  - `--zf-radius-xs: 6px;`
  - `--zf-radius-sm: 8px;`
  - `--zf-radius-md: 10px;`
  - `--zf-radius-lg: 14px;`
  - `--zf-radius-sheet: 16px;`
  - `--zf-radius-xl: 16px;`
  - `--zf-radius-modal: 18px;`
  - `--zf-radius-2xl: 18px;`
- 统一 `--zf-titlebar-chrome-h: var(--zf-titlebar-h);`（移除 Windows/Linux 叠加 `--zf-menubar-h` 的双行高度规则，保留 `--zf-sheet-header-h: 44px`，紧凑模式 `40px`；`--zf-sheet-gap: 8px`，紧凑模式 `6px`）。
- 校准 5 套主题在暗色与亮色模式下的「底座 `--zf-bg-app` < Sheet `--zf-bg-surface` < 卡片 `--zf-bg-card` < 抬升 `--zf-bg-elevated`」四级阶梯，并定义 `--zf-shadow-sheet`（暗色 `none`，亮色 `0 1px 2px rgba(0, 0, 0, 0.04)`），`--zf-card-bg: var(--zf-bg-card)`。

修改 `apps/desktop/src/styles/primitives.css`：
- `.zf-modal` 圆角改用 `var(--zf-radius-modal)`，按钮/输入框/分段/卡片统一遵循新圆角令牌；
- 新增 `.zf-tabs-vertical`、`.zf-tabs-group-label`、`.zf-sheet`、`.zf-sheet-header`（含 `.is-reserve-win-controls` 在 Windows/Linux 下的 `padding-right: 120px`）、`.zf-sheet-body`、`.zf-sheet-resizer`、`.zf-window-controls-overlay` 样式，全部采用 `4px` 栅格与显式过渡属性。

- [ ] **Step 8: 静态类型检查、运行单元测试并提交**

Run: `cd apps/desktop && bun test tests/modalStack.test.ts && npx tsc --noEmit`
Expected: 单测 100% PASS，TypeScript 0 errors。

```bash
git add apps/desktop/src/components/ui/modalStack.ts apps/desktop/src/components/ui/WindowChrome.tsx apps/desktop/src/components/ui/Sheet.tsx apps/desktop/src/components/ui/Modal.tsx apps/desktop/src/components/ui/Tabs.tsx apps/desktop/src/components/ui/index.ts apps/desktop/src/styles/tokens.css apps/desktop/src/styles/primitives.css apps/desktop/tests/modalStack.test.ts
git commit -m "feat(ui): 升级 Kettu 圆角令牌体系并新增 Sheet、纵向 Tabs 与 Portal 弹窗栈原语"
```

---

### Task 2: 工作流平滑曲线路由、轻盈圆角端头与画布精修

**Files:**
- Create: `apps/desktop/src/components/studio/FlowEdgeMarkerDefs.tsx`
- Modify: `apps/desktop/src/components/studio/canvas/edgeRouter.ts`
- Modify: `apps/desktop/src/components/studio/StudioFlowEdge.tsx`
- Modify: `apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx`
- Modify: `apps/desktop/src/components/flow/FlowTopologyGraph.tsx`
- Modify: `apps/desktop/src/components/flow/GhostPlanGateEditor.tsx`
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx`
- Modify: `apps/desktop/src/styles/xyflow.css`
- Test: `apps/desktop/tests/edgeRouter.test.ts`

**Interfaces:**
- Produces:
  - `buildSmoothBezierPath(sourcePos: Point, targetPos: Point, direction: LayoutDirection): { path: string; mid: Point }`（`edgeRouter.ts`）
  - `sampleCubicBezierPoint(p0: Point, c1: Point, c2: Point, p3: Point, t?: number): Point`（`edgeRouter.ts`）
  - `shouldUseSmoothBezier(source: string, target: string, sourcePos: Point, targetPos: Point, direction: LayoutDirection, obstacles: NodeRect[]): boolean`（`edgeRouter.ts`）
  - `FlowEdgeMarkerDefs` 与 `resolveFlowEdgeMarkerUrl(tone: FlowEdgeMarkerTone): string`（`FlowEdgeMarkerDefs.tsx`）

- [ ] **Step 1: 为平滑贝塞尔曲线路由编写失败单元测试**

在 `apps/desktop/tests/edgeRouter.test.ts` 末尾追加测试：

```ts
import {
  buildSmoothBezierPath,
  sampleCubicBezierPoint,
  shouldUseSmoothBezier,
} from "../src/components/studio/canvas/edgeRouter";

describe("smooth bezier edge routing", () => {
  test("前向无障碍边生成三次贝塞尔 C 指令并精确采样中点", () => {
    const res = buildSmoothBezierPath({ x: 100, y: 0 }, { x: 140, y: 160 }, "TB");
    expect(res.path.startsWith("M 100 0 C ")).toBe(true);
    expect(res.path.endsWith("140 160")).toBe(true);
    expect(res.mid.x).toBeCloseTo(120, 1);
    expect(res.mid.y).toBeCloseTo(80, 1);
  });

  test("主轴几乎共线时直接生成利落直线", () => {
    const res = buildSmoothBezierPath({ x: 100, y: 0 }, { x: 101, y: 160 }, "TB");
    expect(res.path).toBe("M 100 0 L 101 160");
    expect(res.mid.x).toBeCloseTo(100.5, 1);
    expect(res.mid.y).toBeCloseTo(80, 1);
  });

  test("中间存在阻挡节点或为回边/自环时回退大圆弧避障路由", () => {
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

  test("sampleCubicBezierPoint 在 t=0/0.5/1 时返回正确坐标", () => {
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
});
```

- [ ] **Step 2: 运行单测确认失败**

Run: `cd apps/desktop && bun test tests/edgeRouter.test.ts`
Expected: FAIL（新增导出函数不存在）。

- [ ] **Step 3: 在 `edgeRouter.ts` 中实现平滑贝塞尔曲线与大圆弧默认半径**

修改 `apps/desktop/src/components/studio/canvas/edgeRouter.ts`：
- 保留 `buildRoundedOrthogonalPath` 向后兼容签名，将默认 `borderRadius` 升级为 `24`（大圆弧过渡）；
- 实现并导出 `sampleCubicBezierPoint`、`buildSmoothBezierPath`、`shouldUseSmoothBezier`（判断非自环、前向、且起点到终点包围区域内无其他障碍节点遮挡）。

Run: `cd apps/desktop && bun test tests/edgeRouter.test.ts`
Expected: PASS（全部通过）。

- [ ] **Step 4: 创建全局共享圆角端头定义 `FlowEdgeMarkerDefs.tsx`**

创建 `apps/desktop/src/components/studio/FlowEdgeMarkerDefs.tsx`：
- 定义 `FlowEdgeMarkerTone = "idle" | "active" | "done" | "warn" | "err" | "dynamic" | "accent"`；
- 导出 `resolveFlowEdgeMarkerUrl(tone: FlowEdgeMarkerTone): string` 返回 `url(#zf-edge-marker-${tone})`；
- 导出 `FlowEdgeMarkerDefs`：渲染全局零尺寸常驻 `<svg aria-hidden="true" style={{ position: "absolute", width: 0, height: 0, overflow: "hidden", pointerEvents: "none" }}><defs>...</defs></svg>`，每个 `<marker>` 为 `viewBox="0 0 8 8" refX="6.5" refY="4" markerWidth="8" markerHeight="8" orient="auto-start-reverse" markerUnits="strokeWidth"`，内部为圆角微弧开放 V 尖路径 `M 1.75 1.75 Q 5.0 4 6.25 4 Q 5.0 4 1.75 6.25`（`fill="none"`, `strokeWidth={1.35}`, `strokeLinecap="round"`, `strokeLinejoin="round"`），着色引用对应 `--zf-*` CSS 令牌（随主题与亮/暗模式自动实时换色）。

- [ ] **Step 5: 更新 `StudioFlowEdge.tsx` 及 4 处工作流画布替换所有 `MarkerType.ArrowClosed`**

- 修改 `apps/desktop/src/components/studio/StudioFlowEdge.tsx`：
  - 优先判断 `shouldUseSmoothBezier`：满足条件时使用 `buildSmoothBezierPath`，标签与 `+` 插入按钮精确置于 `mid`；
  - 绕障长边、返工回边与自环边使用 `buildRoundedOrthogonalPath(points, 24)` 大圆弧平滑路径；
- 修改 `apps/desktop/src/views/WorkflowStudioView.tsx`、`apps/desktop/src/components/flow/FlowTopologyGraph.tsx`、`apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx`、`apps/desktop/src/components/flow/GhostPlanGateEditor.tsx`：
  - 移除 `MarkerType.ArrowClosed` 导入与对象配置，改为 `markerEnd: resolveFlowEdgeMarkerUrl(tone)`；
  - 优化各画布 `fitView` 参数（`padding: 0.16`, `minZoom: 0.58`, `maxZoom: 1.05`）避免初始缩放到 `43%` 看不清文字。

- [ ] **Step 6: 精修 `xyflow.css` 的节点圆角、聚焦环与画布控制条**

修改 `apps/desktop/src/styles/xyflow.css`：
- 节点卡片（`.zf-topo-node`、`.zf-flow-node`、`.zf-studio-control-node`）统一使用 `var(--zf-radius-lg)`（`14px`），优化间距至 `4px` 栅格（`padding: 12px`、`gap: 8px`）；
- 运行中/选中态节点使用清晰柔角聚焦环（`1.5px–2px` 语义色边框 + `0 0 0 3px` 柔晕）；
- 线条默认 `stroke-linecap: round`，柔和细线（常态 `1.5px`，活跃/选中 `2px`）；
- 左下角缩放控件与 `.zf-canvas-hud-bar` 统一 `var(--zf-radius-md)`（`10px`）圆角浮动条样式；
- 移除 `.zf-topo-breadcrumb` 的 `border-radius: 0` 硬直角样式，改为圆角 Sheet 内嵌轻顶条。

- [ ] **Step 7: 运行单测与类型检查并提交**

Run: `cd apps/desktop && bun test tests/edgeRouter.test.ts && npx tsc --noEmit`
Expected: PASS，0 errors。

```bash
git add apps/desktop/src/components/studio/FlowEdgeMarkerDefs.tsx apps/desktop/src/components/studio/canvas/edgeRouter.ts apps/desktop/src/components/studio/StudioFlowEdge.tsx apps/desktop/src/components/studio/WorkflowPreviewCanvas.tsx apps/desktop/src/components/flow/FlowTopologyGraph.tsx apps/desktop/src/components/flow/GhostPlanGateEditor.tsx apps/desktop/src/views/WorkflowStudioView.tsx apps/desktop/src/styles/xyflow.css apps/desktop/tests/edgeRouter.test.ts
git commit -m "feat(graph): 工作流连线升级为平滑曲线与圆角微弧端头并精修画布节点"
```

---

### Task 3: 独立居中设置弹窗（`SettingsModal`）与纵向分类导航

**Files:**
- Create: `apps/desktop/src/utils/settingsFilter.ts`
- Create: `apps/desktop/src/components/SettingsModal.tsx`
- Test: `apps/desktop/tests/settingsFilter.test.ts`
- Modify: `apps/desktop/src/views/SettingsView.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: `Tabs` (`orientation="vertical"`), `registerModal` / `isTopModal` (`modalStack.ts`), `RuntimesView`, `PromptOverridesPane`, `ChannelSettingsPane`, `PluginsView`
- Produces:
  - `SettingsSection = "appearance" | "runtimes" | "channels" | "prompts" | "extensions"`
  - `SettingsModal`（props：`open: boolean; onClose: () => void; initialSection?: SettingsSection; runtimeConfigs: RuntimeView[]; onRuntimeConfigsUpdated: (next: RuntimeView[]) => void; plugins: PluginDescriptor[]; onPluginsUpdated: (next: PluginDescriptor[]) => void; onOpenAssetPackages?: () => void; isRemote?: boolean; remoteLabel?: string | null; onOpenOnboarding?: () => void; onOpenAbout?: () => void`）

- [ ] **Step 1: 为设置分类搜索过滤编写失败单元测试**

创建 `apps/desktop/tests/settingsFilter.test.ts`：

```ts
import { describe, expect, test } from "bun:test";
import { filterSettingsSections, type SettingsSectionMeta } from "../src/utils/settingsFilter";

const ITEMS: SettingsSectionMeta[] = [
  { id: "appearance", label: "外观与主题", group: "常规", keywords: "theme dark light language density 主题 语言 密度" },
  { id: "runtimes", label: "运行时", group: "引擎", keywords: "runtime codex claude model cli 模型 扫描" },
  { id: "prompts", label: "系统提示词", group: "引擎", keywords: "prompt template override 提示词" },
  { id: "channels", label: "IM 通道与配对", group: "集成", keywords: "feishu dingtalk slack webhook 飞书 钉钉 通道" },
  { id: "extensions", label: "系统扩展", group: "集成", keywords: "plugin bundle mcp wasm 插件 组合包" },
];

describe("filterSettingsSections", () => {
  test("空搜索返回全部分类", () => {
    expect(filterSettingsSections(ITEMS, "").map((i) => i.id)).toEqual([
      "appearance",
      "runtimes",
      "prompts",
      "channels",
      "extensions",
    ]);
  });

  test("支持中文与英文关键词大小写不敏感匹配", () => {
    expect(filterSettingsSections(ITEMS, "飞书").map((i) => i.id)).toEqual(["channels"]);
    expect(filterSettingsSections(ITEMS, "CODEX").map((i) => i.id)).toEqual(["runtimes"]);
    expect(filterSettingsSections(ITEMS, "主题").map((i) => i.id)).toEqual(["appearance"]);
  });

  test("无匹配项返回空数组", () => {
    expect(filterSettingsSections(ITEMS, "不存在的关键词xyz")).toEqual([]);
  });
});
```

- [ ] **Step 2: 运行单测确认失败**

Run: `cd apps/desktop && bun test tests/settingsFilter.test.ts`
Expected: FAIL（`Cannot find module '../src/utils/settingsFilter'`）。

- [ ] **Step 3: 实现 `settingsFilter.ts` 并验证测试通过**

创建 `apps/desktop/src/utils/settingsFilter.ts`：

```ts
import type { SettingsSection } from "../views/SettingsView";

export interface SettingsSectionMeta {
  id: SettingsSection;
  label: string;
  group: string;
  keywords: string;
}

/** 按设置分区标题、分组名或中英文关键词进行大小写不敏感过滤。 */
export function filterSettingsSections<T extends SettingsSectionMeta>(
  items: readonly T[],
  query: string
): T[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...items];
  return items.filter(
    (item) =>
      item.label.toLowerCase().includes(needle) ||
      item.group.toLowerCase().includes(needle) ||
      item.keywords.toLowerCase().includes(needle)
  );
}
```

Run: `cd apps/desktop && bun test tests/settingsFilter.test.ts`
Expected: PASS（3 pass, 0 fail）。

- [ ] **Step 4: 重构 `SettingsView.tsx` 导出纯粹的外观面板，并创建 `SettingsModal.tsx`**

- 更新 `apps/desktop/src/views/SettingsView.tsx`：移除 `<TitlebarPortal>` 与旧页面级外壳，抽离并导出 `SettingsSection` 与 `AppearanceSettingsPane`（优化 5 套主题预设网格为自适应均衡布局 `repeat(auto-fit, minmax(144px, 1fr))`，消除 4 列孤儿行；底部快捷键信息条采用柔和圆角容器）；保留薄封装兼容性避免过渡期断编译。
- 创建 `apps/desktop/src/components/SettingsModal.tsx`：
  - 使用 `createPortal(..., document.body)` 渲染独立居中弹窗，挂载时接入 `registerModal` / `isTopModal`，仅顶层时响应 `Escape` 关闭；
  - **左侧纵向导航轨**（`.zf-settings-modal-nav`，宽 `220px`，`< 820px` 自动缩为 `180px`）：
    - 顶部「设置」标题 + 搜索框（实时通过 `filterSettingsSections` 过滤）；
    - 分组纵向 `<Tabs orientation="vertical">` 渲染 5 个分区（常规：`外观与主题`；引擎：`运行时`、`系统提示词`；集成：`IM 通道与配对`、`系统扩展`），搜索导致当前激活项被过滤时自动平滑显示首匹配项或保持明确空态提示；
    - 底部轻量次级按钮区：`初始化向导`（点击关闭设置并触发 `onOpenOnboarding`）、`关于 ZeroFlow`（点击触发 `onOpenAbout`）。
  - **右侧独立滚动详情区**（`.zf-settings-modal-main`）：
    - 顶部轻量标题栏（显示当前分区标题 + 简明说明 + 右上角 `28×28px` 圆角关闭按钮 `×`，含 `title` 与 `aria-label`）；
    - 内容体独立滚动（`overscroll-behavior: contain`），承载 `AppearanceSettingsPane`、`RuntimesView`、`PromptOverridesPane`、`ChannelSettingsPane`、`PluginsView`。

- [ ] **Step 5: 在 `layout.css` 中添加 `.zf-settings-modal*` 样式并适配嵌入式子视图**

修改 `apps/desktop/src/styles/layout.css`：
- 定义 `.zf-settings-modal-backdrop`、`.zf-settings-modal`（`width: min(1040px, 92vw); height: min(760px, 86vh); border-radius: var(--zf-radius-modal);`）、`.zf-settings-modal-nav`、`.zf-settings-modal-main`、`.zf-settings-modal-header`、`.zf-settings-modal-scroll`、`.zf-settings-modal-footer`；
- 针对 `.zf-settings-modal-scroll` 内的 `.zf-config-split`、`.zf-panel` 调整高度与边框收敛，确保 `RuntimesView`、`PromptOverridesPane`、`ChannelSettingsPane`、`PluginsView` 在弹窗内自然铺展且滚动顺畅无双重边框；
- 更新 `.zf-theme-grid` 为 `grid-template-columns: repeat(auto-fit, minmax(144px, 1fr))` 彻底消除孤儿行。

- [ ] **Step 6: 运行单测与类型检查并提交**

Run: `cd apps/desktop && bun test tests/settingsFilter.test.ts && npx tsc --noEmit`
Expected: PASS，0 errors。

```bash
git add apps/desktop/src/utils/settingsFilter.ts apps/desktop/src/components/SettingsModal.tsx apps/desktop/src/views/SettingsView.tsx apps/desktop/src/styles/layout.css apps/desktop/tests/settingsFilter.test.ts
git commit -m "feat(settings): 将设置重构为独立圆角弹窗并采用左侧纵向分类导航"
```

---

### Task 4: 资产中心与运维与度量迁移至圆角 Sheet + 左侧纵向分类导航

**Files:**
- Modify: `apps/desktop/src/views/MarketView.tsx`
- Modify: `apps/desktop/src/views/OpsConsoleView.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: `Sheet`, `SheetHeader`, `Tabs` (`orientation="vertical"`)
- Produces: 两页均新增可选 prop `leadingSlot?: ReactNode`（用于在 macOS 侧栏收起态承接「展开侧栏」按钮），移除两页内全部 `<TitlebarPortal>` 依赖。

- [ ] **Step 1: 改造 `MarketView.tsx` 为圆角 Sheet + 左侧 `180px` 纵向分类轨**

修改 `apps/desktop/src/views/MarketView.tsx`：
- 移除 `TitlebarPortal` 与 `HorizontalScrollStrip` 顶栏投射；
- 外层包裹 `<Sheet className="zf-rail-sheet">`，左侧 `.zf-view-rail`（`180px` 宽）顶部放「资产中心」标题（及 `leadingSlot`）+ `<Tabs<AssetsSection> orientation="vertical" ... />` 纵向列出 6 类资产与计数；
- 右侧 `.zf-rail-main` 顶部为 `<SheetHeader reserveWindowControls title={当前分类名} />`，下方承载原有的工作流/智能体/技能库/MCP/模板/资产包内容（保持现有分栏宽度拖拽、预览画布与操作完全可用）。

- [ ] **Step 2: 改造 `OpsConsoleView.tsx` 为圆角 Sheet + 左侧 `180px` 纵向分类轨**

修改 `apps/desktop/src/views/OpsConsoleView.tsx`：
- 移除 `TitlebarPortal`；
- 外层包裹 `<Sheet className="zf-rail-sheet">`，左侧 `.zf-view-rail`（`180px` 宽）顶部放「运维与度量」标题（及 `leadingSlot`）+ `<Tabs<OpsSection> orientation="vertical" ... />` 纵向列出 `运行健康`、`Worktree`、`工程度量`、`审计与演化`、`IM 告警通知`；
- 右侧顶部 `<SheetHeader reserveWindowControls title={当前分区名} right={各分区筛选/分支/刷新/新建规则控件} />`，主体区流畅滚动展示对应运维面板。

- [ ] **Step 3: 在 `layout.css` 中补充共享 `.zf-rail-sheet` / `.zf-view-rail` / `.zf-rail-main` 样式**

修改 `apps/desktop/src/styles/layout.css`：
- 定义 `.zf-rail-sheet`（横向 Flex 满高圆角 Sheet）、`.zf-view-rail`（`width: 184px; flex-shrink: 0; background: var(--zf-bg-subtle); border-right: 1px solid var(--zf-border-subtle);`）、`.zf-view-rail-head`（`height: var(--zf-sheet-header-h)`，带可拖拽属性）、`.zf-rail-main`（`flex: 1; min-width: 0; display: flex; flex-direction: column;`）；
- 确保 `.zf-market-split` 等嵌套容器在 `.zf-rail-main` 内去掉外层重复阴影与大圆角冲突，保持内圆角层次。

- [ ] **Step 4: 类型检查并提交**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors。

```bash
git add apps/desktop/src/views/MarketView.tsx apps/desktop/src/views/OpsConsoleView.tsx apps/desktop/src/styles/layout.css
git commit -m "feat(views): 资产中心与运维与度量迁移至圆角 Sheet 及左侧纵向导航"
```

---

### Task 5: 其余主视图迁移至单/双圆角 Sheet 架构（运行态势、决策收件箱、会话、编排工坊、助手）

**Files:**
- Modify: `apps/desktop/src/views/ControlTowerView.tsx`
- Modify: `apps/desktop/src/views/ApprovalCenterView.tsx`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`
- Modify: `apps/desktop/src/views/PlainChatView.tsx`
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx`
- Modify: `apps/desktop/src/views/AssistantsView.tsx`
- Modify: `apps/desktop/src/styles/layout.css`
- Modify: `apps/desktop/src/styles/assistants.css`

**Interfaces:**
- Consumes: `Sheet`, `SheetHeader`, `SheetSplitResizer`
- Produces: 所有视图均接受可选 `leadingSlot?: ReactNode`（侧栏收起态展开钮）并彻底移除 `<TitlebarPortal>`。

- [ ] **Step 1: 改造 `ControlTowerView.tsx` 与 `ApprovalCenterView.tsx` 为单圆角 Sheet**

- `ControlTowerView.tsx`：
  - 移除 `<TitlebarPortal>`，整页改为 `<Sheet>` + `<SheetHeader leadingSlot={leadingSlot} reserveWindowControls left={筛选分段 + 就绪状态点} right={项目筛选 + 刷新 + 启动工作流} />`；
  - 将原 4 列硬直角内切遥测条（`.zf-telemetry-strip`）拆分为 4 张等高独立圆角统计卡（`gap: 8px`，`radius="lg"`）；
  - 移除工作流列表卡片行末的 `进入 ->`（`ArrowRight`）按钮，保持整卡点击进入与柔和悬停高亮。
- `ApprovalCenterView.tsx`：
  - 移除 `<TitlebarPortal>`，整页包裹 `<Sheet>` + `<SheetHeader leadingSlot={leadingSlot} reserveWindowControls left={返回按钮 + 标题 + 待处理数} />`，内部保持左右主从审批列表与详情区。

- [ ] **Step 2: 改造 `FlowDetailView.tsx` 与 `PlainChatView.tsx` 为并排双圆角 Sheet**

- 两者均移除 `<TitlebarPortal>`；
- 左对话区包裹为 `<Sheet className="zf-flow-chat-sheet">`，内含 `<SheetHeader leadingSlot={leadingSlot} reserveWindowControls={!browserOpen} ... />`；精简会话顶栏次要元信息排布，确保 1440px 下状态、策略、待审与导出按钮不溢出至 `>` 滚动箭头；
- 右内容浏览器区在展开时包裹为独立 `<Sheet className="zf-flow-browser-sheet">`，顶部直接承载 `ContentBrowserTabBar`（附加 `reserveWindowControls` 预留 Windows 三键空间）；
- 两张 Sheet 中间使用 `<SheetSplitResizer>`（`8px` 透明间隙 + 悬停居中握把）替换原 0px 贴边分割线 `.zf-split-resizer`。

- [ ] **Step 3: 改造 `WorkflowStudioView.tsx` 为并排双圆角 Sheet**

- 移除 `<TitlebarPortal>`；
- 左侧画布区域改为 `<Sheet className="zf-studio-canvas-sheet">`，顶部 `<SheetHeader leadingSlot={leadingSlot} ... />` 紧凑合理编排：流程切换、新建、撤销/重做、添加节点/子流程/布局、校验/试跑/发布，确保 1440px 宽度下「试跑」与「发布」完整直接可见，不再藏在 `>` 滚动按钮之后；
- 右侧属性检查器区域改为独立 `<Sheet className="zf-studio-inspector-sheet">`，顶部 `<SheetHeader reserveWindowControls ... />` 承载 4 项紧凑分段切换（属性/连线、流程、内嵌文件、YAML）；
- 两张 Sheet 之间使用 `<SheetSplitResizer>`（`8px` 间隙）。

- [ ] **Step 4: 改造 `AssistantsView.tsx` 为并排双圆角 Sheet**

- 移除 `<TitlebarPortal>`；
- 左侧助手与群聊列表改为独立 `<Sheet className="zf-asst-list-sheet">`，顶部 `<SheetHeader leadingSlot={leadingSlot} left={标题 + 状态点} right={新建下拉} />`；
- 右侧聊天对话区改为独立 `<Sheet className="zf-asst-chat-sheet">`，顶部 `<SheetHeader reserveWindowControls ... />`；
- 中间保留 `8px` 柔和间距，同步更新 `apps/desktop/src/styles/assistants.css` 适配圆角 Sheet。

- [ ] **Step 5: 更新 `layout.css` 双 Sheet 工作台与控制塔统计卡样式，检查编译并提交**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors。

```bash
git add apps/desktop/src/views/ControlTowerView.tsx apps/desktop/src/views/ApprovalCenterView.tsx apps/desktop/src/views/FlowDetailView.tsx apps/desktop/src/views/PlainChatView.tsx apps/desktop/src/views/WorkflowStudioView.tsx apps/desktop/src/views/AssistantsView.tsx apps/desktop/src/styles/layout.css apps/desktop/src/styles/assistants.css
git commit -m "feat(views): 将全部主工作区视图迁移至 Kettu 式单/双圆角 Sheet 布局"
```

---

### Task 6: 切换新窗口外壳、彻底移除顶部菜单栏与全局顶栏、接入设置弹窗并修复侧栏瑕疵

**Files:**
- Delete: `apps/desktop/src/components/TitlebarMenuBar.tsx`
- Delete: `apps/desktop/src/components/WindowTitleBar.tsx`
- Delete: `apps/desktop/src/components/ui/TitlebarSlot.tsx`
- Modify: `apps/desktop/src/components/ui/index.ts`
- Modify: `apps/desktop/src/components/CommandPalette.tsx`
- Modify: `apps/desktop/src/App.tsx`
- Modify: `apps/desktop/src/styles/layout.css`
- Modify: `apps/desktop/src-tauri/src/window_chrome.rs`

**Interfaces:**
- Consumes: `SettingsModal`, `FlowEdgeMarkerDefs`, `WindowControls`, `useWindowDragHandlers`, `Sheet`, `SheetHeader`
- Produces: 完整的无顶栏、无顶部菜单栏 Kettu 桌面窗口壳层与独立设置弹窗状态流。

- [ ] **Step 1: 删除废弃顶栏/菜单栏文件并清理 `ui/index.ts` 导出**

- 删除 `TitlebarMenuBar.tsx`、`WindowTitleBar.tsx`、`TitlebarSlot.tsx`；
- 在 `apps/desktop/src/components/ui/index.ts` 中移除 `TitlebarPortal` / `TitlebarSlotProvider` / `useTitlebarSlot` 导出。

- [ ] **Step 2: 增强 `CommandPalette.tsx` 承接原 Windows 菜单栏全局命令**

修改 `apps/desktop/src/components/CommandPalette.tsx`：
- `onNavigateTab` 移出 `"settings"`，改为独立回调 `onOpenSettings: () => void`；
- 新增可选回调：`onNewLocalWindow?: () => void`、`onOpenRemoteConnect?: () => void`、`onToggleTheme?: () => void`、`onOpenAbout?: () => void`，在命令面板「动作」分组中补齐「新建本地窗口」「远程连接」「切换明暗模式」「关于 ZeroFlow」，确保去掉 Windows 菜单栏后所有全局功能均有直观入口。

- [ ] **Step 3: 重构 `App.tsx` 窗口外壳、侧栏与设置弹窗接入**

修改 `apps/desktop/src/App.tsx`：
- 移除 `TitlebarSlotProvider`、`TitlebarPortal`、`WindowTitleBar`、`SettingsView` 路由分支；
- `Tab` 类型移除 `"settings"`；新增 `settingsOpen` 与 `settingsSection` 状态及 `openSettings(section?: SettingsSection)`（不触发 `runWithStudioGuard`，保留背景上下文）；
- 窗口顶层挂载 `<FlowEdgeMarkerDefs />` 与 `<WindowControls onMaximizedChange={setWindowMaximized} />`；
- 侧栏最顶部渲染 `.zf-sidebar-topbar`（带 `data-tauri-drag-region` 与 `useWindowDragHandlers()`）：
  - 展开态：macOS 预留左侧 `76px` 红绿灯安全区，展示 `<BrandMark size={18} /> ZeroFlow` + 右侧「收起侧栏」图标按钮；
  - 收起态：侧栏顶部预留 macOS 红绿灯呼吸区 + 品牌图标，将「展开侧栏」按钮（`collapsedSidebarExpandBtn`）作为 `leadingSlot` 传给当前主视图的第一张 `<SheetHeader>`；
- `tab === "plugin"` 扩展视图与 `tab === "flow"` 空态统一包裹在 `<Sheet>` + `<SheetHeader>` 中；
- 渲染 `<SettingsModal open={settingsOpen} onClose={() => setSettingsOpen(false)} initialSection={settingsSection} ... onOpenOnboarding={() => { setSettingsOpen(false); setOnboardingOpen(true); }} onOpenAbout={() => setAboutOpen(true)} />`；
- 移除 `is-flow-viewport` 特殊贴边分支，主内容区统一 `.zf-main-stage`（四周 `8px` 柔和留白）。

- [ ] **Step 4: 修复侧栏状态点重叠与计数徽标统一，并清理废弃 CSS**

修改 `apps/desktop/src/styles/layout.css`：
- 删除废弃的 `.zf-window-menubar-*`、`.zf-menubar*`、`.zf-titlebar*`、`.zf-content-viewport.is-flow-viewport` 规则；
- `.zf-sidebar` 移除 `border-right: 1px solid var(--zf-border-subtle)` 硬竖线，改为依靠 `.zf-main-stage` 的 `8px` 间距与表面色阶自然分隔；
- 修复 `.zf-session-row-main` 与 `.zf-session-dot`：改为 `display: inline-flex; align-items: center; gap: 8px`，`.zf-session-dot` 使用独立 `flex-shrink: 0` 圆形状态点（`width: 6px; height: 6px; border-radius: 999px`）+ `box-shadow: 0 0 0 3px <soft-halo>` 柔环（Signature），彻底杜绝蓝点覆盖标题首字；
- 统一「助手」未读徽标（`.zf-unread-badge`）与「决策收件箱」计数微标为低饱和高对比的克制计数胶囊（常规用 `var(--zf-warn-soft)` + `var(--zf-warn-fg)`，仅含 `@我` 时用 `var(--zf-err-soft)` + `var(--zf-err-fg)`）。

- [ ] **Step 5: 微调 `window_chrome.rs` macOS 红绿灯垂直居中坐标**

修改 `apps/desktop/src-tauri/src/window_chrome.rs`：
- 将 `.traffic_light_position(tauri::LogicalPosition::new(16.0, 21.0))` 微调至 `(16.0, 20.0)`，与新 `44px` `.zf-sidebar-topbar` 中心线精确对齐。

- [ ] **Step 6: 运行全量前端单测、TypeScript 编译、Vite 生产构建与 Rust 校验并提交**

Run:
```bash
cd apps/desktop && bun test && npx tsc --noEmit && npm run build
```
and
```bash
cargo check -p zeroflow-desktop
```
Expected: 全部单测 PASS、TypeScript 0 errors、Vite build 成功、Cargo check 0 errors 0 warnings。

```bash
git add -A apps/desktop/src apps/desktop/src-tauri/src/window_chrome.rs
git commit -m "feat(shell): 下线顶部菜单栏与全局顶栏，接入独立设置弹窗与侧栏精修"
```

---

### Task 7: 同步仓库设计规范并完成暗/亮双模式浏览器实景验收

**Files:**
- Modify: `AGENTS.md`

- [ ] **Step 1: 更新 `AGENTS.md` 中的 UI 布局与组件规范**

更新 `AGENTS.md` 第五、六、八节：
- 同步最新圆角阶梯、Kettu 式「底座 + 独立圆角 Sheet + 无顶部菜单栏/无全局横贯顶栏」架构、`SheetHeader` 拖拽双保险、独立设置弹窗（纵向分类栏）、平滑曲线工作流连线与验收清单。

- [ ] **Step 2: 卫生自查（无 `< 11px` 字号、无 `transition: all`、无新增硬编码色值）**

Run:
```bash
grep -rnE "transition:\s*all|font-size:\s*(10|9|8)(\.\d+)?px|MarkerType\.ArrowClosed|TitlebarPortal|TitlebarMenuBar" apps/desktop/src --exclude-dir=node_modules || echo "CLEAN"
```
Expected: `CLEAN`（或仅剩已有历史非改动项，所有旧顶栏/实心箭头零残留）。

- [ ] **Step 3: 浏览器双模式实景验收（`http://localhost:1420`）**

启动本地 Vite dev server，使用 `browser` subagent 在 `1440×900` 视口下分别验证**暗色（石墨）**、**亮色（石墨）**与**暖砂工坊**模式，截取并人工肉眼复核以下画面：
1. 运行态势（无顶部菜单栏/无全局横贯顶栏、圆角 Sheet、4 张独立圆角统计卡、无 `进入 →` 箭头）
2. 独立设置弹窗（点击左下角「设置」弹出居中 `18px` 圆角弹窗、背景会话保持不动、左 `220px` 纵向 5 分类切换与搜索过滤、主题网格无孤儿行、二级弹窗与 `Esc` 逐层关闭）
3. 编排工坊（双圆角 Sheet + `8px` 拖拽间隙、平滑有机曲线与圆角微弧端头、1440px 下「试跑」「发布」完整可见不溢出）
4. 会话详情页（双圆角 Sheet、侧栏选中态状态点与文字零重叠、右侧拓扑曲线清晰可读）
5. 资产中心与运维与度量（圆角 Sheet + 左侧 `180px` 纵向分类轨）
6. 助手页（双圆角 Sheet、侧栏计数徽标柔和统一）
7. 控制台 0 未捕获 JS / React 错误。

如发现任何视觉细节或交互瑕疵，立即现场修复并重新验证构建与截图，直至 100% 达标。

- [ ] **Step 4: 提交规范更新与验收收尾**

```bash
git add AGENTS.md
git commit -m "docs(agents): 同步 ZeroFlow Kettu 圆角风 UI 规范与验收清单"
```

# 画布自动布局、正交避障连线与编辑体验重构设计

- **日期**：2026-12-29
- **状态**：待审阅
- **适用范围**：`apps/desktop`（`WorkflowStudioView`、`FlowTopologyGraph`、`WorkflowPreviewCanvas`、`GhostPlanGateEditor`）
- **后端影响**：无（Rust 侧已将 `.zf.layout.json` 作为不透明 JSON 字符串原样存储与透传）

---

## 一、背景与问题根因

结合真实复杂工作流样例（如 [workflow.zf.yaml](../../../official-plugins/superpowers/workflow.zf.yaml)：含多出口分诊、非对称并行分支、跨层汇合、多条错误返工回边、自环），当前画布存在三类核心问题：

### 1. 自动布局与节点尺寸脱节
1. **估算尺寸与实际渲染不一致**：[studioLayout.ts](../../../apps/desktop/src/components/studio/studioLayout.ts) 默认使用 `228×122` 估算节点尺寸，未考虑多行状态指示器与端口区；对 4 端口节点（如 `intake`）算出宽度 `388px`，而 [xyflow.css](../../../apps/desktop/src/styles/xyflow.css) 对 `.zf-flow-node` 施加了 `max-width: 300px` 夹断。同时首次加载/同步时未传入 DOM `measured` 尺寸（仅手动点击「布局」时传入）。
2. **缺少跨层虚拟节点（Dummy Nodes）**：如 `quick-execute → verify-and-finish` 等跨多层长边没有在中间层预留通道，连线直接穿过中间卡片。
3. **自环被过滤**：`studioLayout.ts` 排除了 `source === target` 的边（如 `brainstorm → brainstorm` 自我澄清返工），布局与路由均未预留空间。
4. **仅支持单一竖向（`TB`）**：ZeroFlow 节点卡片为宽大于高的横矩形，多分支并行时竖排容易过度横向拉伸。

### 2. 连线路由与标签叠压
1. **多条回边共用同一条轨道**：[StudioFlowEdge.tsx](../../../apps/desktop/src/components/studio/StudioFlowEdge.tsx) 对所有 `targetY <= sourceY + 12` 的边均使用同一套 `sideX = max(srcRight, tgtRight) + 42`、`drop = 24`、`rise = 26`，导致多条错误返工回边与标签叠成一条粗线；且回边兜底宽度写死 `228`，与运行画布 `TOPO_NODE_BASE_WIDTH = 280` 不一致。
2. **前向边无避障路由**：直接调用 React Flow 内置 `getSmoothStepPath`，不感知其他节点包围盒，斜向边与汇聚边频繁穿模或末端重叠。
3. **标签与 `+` 插入按钮无防碰撞**：多条边标签胶囊和常驻 `+` 按钮互相遮挡线条。

### 3. 画布编辑体验缺口（对照 draw.io / Figma / n8n）
1. **无动态对齐参考线与网格吸附**，手动排布效率低。
2. **拖拽节点不进 Undo/Redo 栈**：节点位置直接写入 `positionsRef`，只有 YAML 变更进 `undoStack`，拖歪后无法 `Cmd/Ctrl+Z` 撤销。
3. **插入/新增节点直接制造重叠**：`insertNodeOnEdge` 直接落在中点不推开下游；`addNode` 直接落在 `maxX + 280` 容易飞出可视区。
4. **缺少常用图形编辑能力**：无框选多选批量对齐/分布、复制/粘贴/克隆、方向键微调、连线端点重连（`onReconnect`）、拖线至空白处快捷建节点、悬停高亮上下游链路、缩放百分比 HUD。

---

## 二、总体目标与边界

### 本期目标（方案 B 全量）
1. 引入 **`elkjs`**（`LAYERED` + `ORTHOGONAL` + 端口顺序固定 + 回边/自环通道分离 + `TB`/`LR` 双方向），统一服务 4 处画布。
2. 构建**三级连线路由 + 标签避让 + 悬停链路高亮**，彻底解决叠线、穿模和遮挡问题。
3. 在编排工坊补齐 draw.io / n8n 核心编辑体验：对齐参考线、网格吸附开关、统一 Undo/Redo、框选批量对齐/分布、复制粘贴克隆、方向键微调、端点重连、拖线建节点、插节点自动让位、缩放百分比 HUD。
4. 保持 `.zf.layout.json`（`schema: "zeroflow-layout/v1"`）向后兼容，不改动 Rust 后端。

### 非目标（留待后续二期）
- 手动拖拽任意连线线段/拐点（持久化自由 `waypoints`）。
- 四向任意自由锚点切换。
- 画布装饰性分组框、自由文本便签。

---

## 三、架构与模块划分

新增代码集中在 `apps/desktop/src/components/studio/canvas/`，避免继续膨胀 [WorkflowStudioView.tsx](../../../apps/desktop/src/views/WorkflowStudioView.tsx)：

```text
apps/desktop/src/components/studio/canvas/
├── types.ts                  # 布局方向、边路由点、对齐线、历史快照等共享类型
├── elkLayout.ts              # elkjs 动态加载单例、TB/LR 分层正交布局与结果缓存
├── edgeRouter.ts             # 圆角正交路径生成、自环回路、拖动后实时避障与多轨回边分配、标签避让
├── layoutOps.ts              # 纯函数：多选对齐/分布、插节点下游推开、新增节点避让落点、节点克隆
├── snapGuides.ts             # 纯函数：计算拖拽吸附偏移与对齐参考线
├── SnapGuidesOverlay.tsx     # 在 React Flow 视口坐标系内渲染发丝级参考线
├── useCanvasHistory.ts       # 统一 Undo/Redo 历史管理 Hook（最多 50 步）
├── CanvasFloatingControls.tsx# 画布悬浮工具条：方向切换、网格吸附、框选/抓手、缩放 HUD、多选对齐条
└── QuickConnectMenu.tsx      # 拖线到空白画布松开时的快捷建节点浮菜单
```

现有文件的职责收口：
- [studioLayout.ts](../../../apps/desktop/src/components/studio/studioLayout.ts)：保留为**同步瞬时占位布局**（补齐自环保留、与 `computeNodeCardWidth` 对齐），确保 ELK 异步返回前首帧不空白不闪烁。
- [StudioFlowEdge.tsx](../../../apps/desktop/src/components/studio/StudioFlowEdge.tsx)：改用 `edgeRouter.ts` 渲染三级路由、按 `laneIndex` 分离回边、仅悬停/选中时显现 `+` 插入按钮，并支持悬停链路高亮状态类。
- [StudioFlowNode.tsx](../../../apps/desktop/src/components/studio/StudioFlowNode.tsx)、[FlowTopologyNode.tsx](../../../apps/desktop/src/components/flow/FlowTopologyNode.tsx)、[CompoundGroupNode.tsx](../../../apps/desktop/src/components/flow/CompoundGroupNode.tsx)：新增可选 `layoutDirection?: "TB" | "LR"` 字段，动态切换 `Handle` 方向与端口栏排布（`TB`：入 `Top` / 出 `Bottom` 横排；`LR`：入 `Left` / 出 `Right` 竖排）。
- [xyflow.css](../../../apps/desktop/src/styles/xyflow.css)：放宽 `.zf-flow-node` 的 `max-width`（从 `300px` 放宽至 `420px`，与 `computeNodeCardWidth` 一致），补充 `LR` 端口布局、参考线、悬浮控制条、链路高亮/弱化样式（全部使用 `--zf-*` 三层 Token，无硬编码色值，字号 ≥ `11px`，显式 `transition` 属性）。

---

## 四、核心设计细节

### 1. ELK 分层正交布局（`elkLayout.ts`）

- **按需加载与单例**：使用动态 `import("elkjs/lib/elk.bundled.js")` 延迟加载并缓存单个 `ELK` 实例，避免增加主包首屏解析开销。
- **核心布局参数**：
  - `elk.algorithm`: `"layered"`
  - `elk.direction`: `"DOWN"`（对应 `"TB"`）或 `"RIGHT"`（对应 `"LR"`）
  - `elk.edgeRouting`: `"ORTHOGONAL"`
  - `elk.layered.nodePlacement.strategy`: `"NETWORK_SIMPLEX"`
  - `elk.layered.crossingMinimization.strategy`: `"LAYER_SWEEP"`
  - `elk.layered.considerModelOrder.strategy`: `"NODES_AND_EDGES"`
  - `elk.layered.thoroughness`: `"7"`
  - `elk.layered.feedbackEdges`: `"true"`
  - `elk.layered.mergeEdges`: `"false"`（禁止合并平行边，保证每条输出端口清晰独立）
  - `elk.layered.spacing.nodeNodeBetweenLayers`: `"76"`
  - `elk.spacing.nodeNode`: `"56"`
  - `elk.spacing.edgeEdge`: `"18"`
  - `elk.spacing.edgeNode`: `"28"`
  - `elk.layered.spacing.edgeEdgeBetweenLayers`: `"18"`
  - `elk.layered.spacing.edgeNodeBetweenLayers`: `"28"`
  - `elk.spacing.portPort`: `"16"`
  - `elk.padding`: `"[top=24,left=24,bottom=24,right=24]"`
- **显式端口与起止约束**：
  - 每个节点声明 `layoutOptions: { "elk.portConstraints": "FIXED_ORDER" }`；
  - `start` 节点额外声明 `"elk.layered.layering.layerConstraint": "FIRST"`，`end` 节点声明 `"LAST"`；
  - 输入端口固定 `id: "in"`，位于 `NORTH`（`TB`）或 `WEST`（`LR`）；
  - 输出端口按 `outputs` 顺序位于 `SOUTH`（`TB`）或 `EAST`（`LR`）；
  - 节点尺寸优先取真实 `measuredSizes`，缺失时调用 `estimateStudioNodeSize(node, { direction })`（同时保证 `computeNodeCardWidth` 不被 CSS `max-width` 夹断）。
- **两阶段执行时序**：
  1. 图首次载入或结构变化时，若无有效保存布局，先用同步 `computeStudioLayout` 瞬时落位，让 React Flow 完成 DOM 测量；
  2. `useNodesInitialized` 就绪并收集到全部节点 `measured` 尺寸后，触发 `computeElkLayout()`，使用返回坐标与 `edgeRoutes` 一次性更新并平滑 `fitView`；
  3. 仅在缓存键（节点 ID/尺寸/方向/边拓扑）变化时重算，使用递增请求号丢弃过期异步结果，杜绝竞态覆盖。
- **复合子图（`FlowTopologyGraph`）**：
  - 采用两阶段 ELK 布局：先对每个已展开的子容器调用 `computeElkLayout()` 得到子图精确坐标与包围盒尺寸，再将子容器尺寸作为外层 `measuredSizes` 调用外层 `computeElkLayout()`。
- **坐标对齐与取整**：所有输出的节点 `x/y` 与路径关键点均通过 `Math.round(...)` 取整。

### 2. 三级连线路由、回边分轨与标签防碰撞（`edgeRouter.ts` & `StudioFlowEdge.tsx`）

定义统一边路径结构：

```ts
export interface Point { x: number; y: number; }
export interface EdgeRoute {
  points: Point[];
  labelPos?: Point;
}
```

渲染优先级（高 → 低）：
1. **ELK 正交路径（`data.routePoints`）**：当边关联的源/目标节点未被手动拖动偏离时，直接消费 ELK `sections[0]` 的 `startPoint → bendPoints → endPoint`，经 `buildRoundedOrthogonalPath(points, 10)` 转为带圆角的 SVG path。
2. **自环专用回路（`source === target`）**：
   - `TB`：从底部源端口向下出线 → 向右绕过节点右边缘（偏移 `32 + selfLoopIndex * 22`）→ 升至节点顶部上方 → 回到 `in` 端口；
   - `LR`：从右侧源端口向右出线 → 向上绕过节点上边缘（偏移 `32 + selfLoopIndex * 22`）→ 移至节点左侧外 → 回到 `in` 端口。
3. **实时避障 + 多轨通道路由**：当节点被手动拖动导致旧 ELK 路由失效（清空对应边的 `edgeRoutes`）或旧版 `.zf.layout.json` 缺少 `edgeRoutes` 时触发：
   - **同侧回边自动分轨（`laneIndex`）**：对作用域内所有回边（`TB` 下 `targetY <= sourceY + 12`、`LR` 下 `targetX <= sourceX + 12`）按源位置排序分配 `laneIndex = 0, 1, 2...`，垂直/水平外侧通道按 `40 + laneIndex * 20` 递增，出/入转折高度按 `20 + (laneIndex % 4) * 14` 错开，避免平行回边叠成一条线。
   - **前向避障折线**：计算源端口与目标端口之间的直/折线，若中间段穿过任意非源/目标节点包围盒（扩展 `16px` 安全边距），自动从最近的障碍外侧（左/右或上/下）绕行。

**标签防碰撞与 `+` 按钮收口**：
- 优先使用 `data.labelPos`（来自 ELK 或回边通道中点）；
- 在渲染前由 `resolveEdgeLabelPositions()` 对同一作用域所有带文字的边标签做矩形重叠检测（按近似宽度 `max(44, textLen * 11 + 16)`、高度 `22` 估算），发生重叠时沿法向或段方向交替偏移（步长 `26px`），直到互不遮挡或达到最大尝试次数（8 次）；
- `+` 插入按钮默认仅在边被 **hover 或 selected** 时显示（`opacity: 0 → 1`），且位于文字胶囊之外（无标签时居中），不再常驻挡线。

**悬停/选中链路高亮（Focus Path）**：
- 在四处画布统一维护 `hoveredNodeId` / `hoveredEdgeId`（结合 `selectedNodeId` / `selectedEdgeId`）；
- 当鼠标悬停在某节点上时（仅在非拖拽状态下生效），BFS 计算其直接上下游相邻边与节点（或沿同方向可达路径，先采用**1 跳直连上下游 + 当前节点**避免大图中全亮失效），未命中元素添加 `.is-dimmed`（`opacity: 0.28`，过渡 `150ms`）；
- 悬停某条边时，高亮该边及其源/目标节点，其余元素弱化。

### 3. draw.io 式画布编辑体验（`WorkflowStudioView`）

1. **动态对齐参考线 + 网格吸附**：
   - `snapGuides.ts` 在 `onNodeDrag` 期间将拖拽节点的左/水平中/右（X 轴）与顶/垂直中/底（Y 轴）与其他所有节点逐一比较，阈值 `6px`（按当前缩放比例自适应 `6 / zoom`，至少 `4px`）；
   - 命中时吸附到对齐位置并通过 `SnapGuidesOverlay`（`<ViewportPortal>` 内）绘制 `1px` `--zf-accent` 虚线参考线；`onNodeDragStop` 时清空参考线；
   - 工具条提供「网格吸附（8px）」开关（持久化到 `localStorage`，默认关闭以免干扰智能参考线，开启后优先吸附 `8px` 网格）。

2. **统一 Undo/Redo（`useCanvasHistory.ts`）**：
   - 历史栈条目：`{ yaml: string; positions: Record<string, Point>; direction: LayoutDirection; edgeRoutes: Record<string, EdgeRoute> }`；
   - 上限 50 步；
   - 触发入栈的操作：所有 YAML 语义编辑、节点拖拽结束（`onNodeDragStop`，位置真正变化时才入栈）、批量对齐/分布、自动布局、TB/LR 切换、插节点、粘贴/克隆、连线端点重连、方向键微调（连续按键 `400ms` 内防抖合并为一条）；
   - `onNodeDragStart` 记录拖动前快照，保证拖完按一次 `Cmd/Ctrl+Z` 精准回到拖动前。

3. **框选与多选批量对齐/分布**：
   - 画布悬浮条支持切换「抓手（pan）」与「框选（select）」模式（抓手模式下也可按住 `Shift` 临时框选）；
   - `selectionMode={SelectionMode.Partial}`；
   - 选中 ≥ 2 个节点时，在画布底部居中浮现紧凑对齐条（复用 `<Button>`、`title` + `aria-label`）：左对齐、水平居中、右对齐、顶对齐、垂直居中、底对齐、水平等距分布（≥3 个节点可用）、垂直等距分布（≥3 个节点可用）；
   - 移动后清空受影响边的 `edgeRoutes` 并入 Undo 栈。

4. **连线交互升级**：
   - **端点重连（`onReconnect`）**：启用 React Flow `edgesReconnectable={!isCurrentBuiltin}`，拖动已连接边的源/目标端重新挂载到新端口或新节点（复用与 `onConnect` 相同的非法边拦截：禁 `end` 出、禁入 `start`、禁重复边）；
   - **拖线到空白处快捷创建节点（`onConnectEnd`）**：当用户从任意源端口拖出连接线并在画布空白区域松开时，记录起始 `(sourceNodeId, sourceHandle)` 与松手画布坐标 `flowPos`，弹出 `QuickConnectMenu`（选项：新建任务节点 / 新建子工作流），确认后在 `flowPos` 创建节点并自动建立连线。

5. **插入与新增不重叠**：
   - **中点插节点自动推开下游（`pushDownstream`）**：`insertNodeOnEdge` 在 `(src + tgt)/2` 落位新节点后，计算新节点包围盒与下游可达节点是否重叠/间距不足（`gap = 56`），若不足则沿当前主轴（`TB` 沿 `+Y`、`LR` 沿 `+X`）整体平移下游可达子图 `nodeMainSize + gap`，并清除相关边 `edgeRoutes` 触发实时避障重路由；
   - **新增节点落在视口中心附近**：`addNode` 使用 `rfInstance.screenToFlowPosition` 取画布中心坐标，若与现有节点重叠则按 `(40, 40)` 步进偏移直到找到空位，保证新节点始终出现在视野内。

6. **高效快捷键与视图控制**：
   - 在 [shortcuts.ts](../../../apps/desktop/src/platform/shortcuts.ts) 注册新快捷键（避免与现有 `studioSave` / `studioUndo` / `studioRedo` 冲突）：
     - `studioCopy`：`Mod+C`（复制选中节点，过滤 `start`/`end` 控制节点）
     - `studioPaste`：`Mod+V`（粘贴到偏移 `(32, 32)` 处，重生成唯一 ID 与边映射）
     - `studioDuplicate`：`Mod+D`（就地克隆选中节点）
     - `studioFitView`：`Mod+0`（适配视图，并在非输入态支持单键 `F`）
   - 方向键微调选中节点：`Arrow` 移 `4px`，`Shift+Arrow` 移 `16px`（仅非输入态且选中非只读节点时生效）；
   - 缩放百分比 HUD：在 `CanvasFloatingControls` 中实时显示如 `85%`，点击重置为 `100%`，并附带「适配视图」与「自动布局」快捷按钮。

7. **画布内悬浮工具条布局**：
   - 避免与左上角作用域面包屑、右上角 `<MiniMap />` 及右下角编排助手气泡（`.zf-studio-copilot-fab`）冲突：
     - **左下角**（`Controls` 右侧或紧邻顶部集成）：`CanvasFloatingControls`（抓手/框选、网格吸附、TB/LR 方向切换、缩放百分比）；
     - **底部居中**（仅多选 ≥ 2 个节点时出现）：批量对齐/分布浮条；
     - **顶栏工具栏**保持精简，不堆砌过多按钮。

---

## 五、数据格式与向后兼容

`.zf.layout.json` 保持 `schema: "zeroflow-layout/v1"`，所有新增字段均为可选：

```json
{
  "schema": "zeroflow-layout/v1",
  "direction": "TB",
  "nodes": {
    "intake": { "x": 360, "y": 140, "collapsed": false }
  },
  "edgeRoutes": {
    "sp-e1": {
      "points": [
        { "x": 420, "y": 74 },
        { "x": 420, "y": 140 }
      ],
      "labelPos": { "x": 420, "y": 107 }
    }
  }
}
```

兼容策略：
- **读取旧文件**（无 `direction`、无 `edgeRoutes`）：`direction` 默认 `"TB"`，保留已有节点 `x/y`，所有边自动走实时避障 + 多轨通道路由（`edgeRouter.ts`），用户点击「布局」或切换方向时升级生成完整 `edgeRoutes`。
- **脏状态判定（`isDirty`）**：`serializeLayoutSignature` 同时纳入 `direction` 与节点坐标（不含临时的实时重路由缓存），确保手动拖动和切换布局方向正确点亮「发布更改」。
- **失效路由清理**：当节点被拖动、删除、重命名或批量对齐时，自动剔除关联边的旧 `edgeRoutes`，切回实时避障路由。

---

## 六、风险与兜底

1. **`elkjs` 包体积与首屏性能**：使用动态 `import()` 按需分包，仅在进入编排工坊/拓扑画布/预览画布时加载；等待期间用同步 `computeStudioLayout` 兜底。
2. **React Flow v12 节点隐藏问题**：沿用现有约定，更新节点数组时保留同 ID 节点的 `measured` 字段，避免 `ResizeObserver` 不触发导致节点停留在 `visibility: hidden`。
3. **SVG Marker ID 冲突**：继续保持各 React Flow 实例唯一 `id`（`zf-studio-flow`、`zf-topology-flow`、`zf-market-preview-flow`），避免 Windows WebView2 下箭头消失。
4. **React Hooks 铁律**：所有新增 Hook 严格置于组件顶层，严禁出现在任何提前 `return` 之后。
5. **UI 与样式合规**：严格复用 `components/ui/`，禁止硬编码色值与阴影、禁止 `< 11px` 字号、禁止 `transition: all`，纯图标按钮同时提供 `title` 与 `aria-label`。
6. **只读模式保护**：内置/插件只读工作流禁用拖拽、吸附参考线、重连、快捷建节点、对齐、复制粘贴和方向键微调，但仍保留 TB/LR 视图切换（不标脏）、悬停链路高亮、缩放 HUD 与 Fit View。

---

## 七、测试与验收方案

### 自动化单元测试
在 `apps/desktop/src/components/studio/canvas/` 下补齐纯函数单元测试（引入前确认项目是否已有测试 runner；若无则使用 Node 原生 `node --test` 或轻量 `vitest`）：
- `edgeRouter.test.ts`：
  - 圆角正交路径 SVG 合法性与零长度段剔除；
  - 自环路径在 `TB`/`LR` 下绕出节点包围盒且多条自环间距递增；
  - 多条回边分配互不重叠的 `laneIndex` 与独立走廊坐标；
  - 前向避障路径不穿过中间障碍节点包围盒；
  - 标签防碰撞算法在密集标签下产出互不重叠的矩形。
- `snapGuides.test.ts`：边缘/中心对齐命中、阈值边界、网格吸附优先级。
- `layoutOps.test.ts`：左/中/右/顶/底对齐、水平/垂直等距分布、`insertNodeOnEdge` 下游推开后无包围盒重叠、节点克隆 ID 去重与边引用重写。
- `elkLayout.test.ts`：用 `superpowers` 同构复杂图（多出口分诊、跨层长边、多条回边、自环）验证 `elkjs` 在 `TB` 与 `LR` 下所有节点包围盒两两零重叠、每条边包含有效 `sections` 路径。

### 构建与实景验收
1. `cd apps/desktop && npx tsc --noEmit && npm run build`（0 errors）。
2. 浏览器实景核查 `http://localhost:1420`：
   - 暗色与亮色双模式下对比度、参考线、悬浮控制条、多选对齐浮条与弱化高亮效果；
   - 载入 `superpowers` 等复杂流程验证 `TB`/`LR` 双方向下无节点重叠、无回边叠线、无自环穿模、无标签压盖；
   - 验证拖拽入 Undo/Redo、多选对齐、端点重连、拖线建节点、插节点自动推开下游、复制/粘贴/克隆、方向键微调、缩放 HUD；
   - 同步核查运行拓扑（`FlowTopologyGraph`，含展开复合子图）与市场预览画布（`WorkflowPreviewCanvas`）。

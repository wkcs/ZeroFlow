# ZeroFlow 桌面端 Kettu 圆角风 UI 重构设计规格

- **日期**：2027-01-01
- **状态**：待审阅
- **关联分支**：`redesign_zeroflow_rounded_ui`
- **参考基准**：Kettu 桌面端界面语言（`kettu.sh` / `KettuAI/Kettu`）+ `unslop` 视觉规范

---

## 一、背景、目标与 Unslop 视觉方向

### 1.1 现状视觉审计结论

基于本地预览（`http://localhost:1420`，1440×900 暗色桌面视口）对运行态势、设置、编排工坊、会话详情与资产中心 5 个核心界面的实景核查，现有 UI 存在以下结构性与视觉问题：

1. **硬直线与直角切割过多**：全宽顶部标题栏（`44px`）叠加 Windows 独立菜单条（`32px`），与侧栏直通竖线以及会话页/编排工坊/助手页的直角贴边分栏（`is-flow-viewport`）形成多处 90° 十字硬切线，界面显得生硬紧绷。
2. **顶栏横向溢出与生硬滚动箭头**：在 1440px 视口下，编排工坊将「试跑」「发布」挤入 `[>]` 滚动箭头之后，会话页将「总编排」「待审」等状态控件挤入 `[>]` 滚动箭头之后。
3. **直来直去的折线与粗尖箭头**：编排工坊、会话实时拓扑图与资产预览画布均采用 90° 正交折线路由 + 16×16 实心尖锐三角箭头（`MarkerType.ArrowClosed`）；垂直列节点因宽度微差产生生硬的小 S 折弯；运行态势列表卡片行末带有冗余的 `进入 →` 箭头。
4. **设置页打断上下文且布局失衡**：设置占用全屏主视图路由，点击设置会切走当前会话/编排工坊；顶部横向排 5 个分类标签页；主题预设 5 张卡按 4 列排布留下单卡孤儿行。
5. **侧栏与控件细节瑕疵**：选中会话时蓝色状态点与标题首字重叠；「助手」高饱和纯红大药丸（`#d93025`）与「决策收件箱」琥珀纯数字风格不统一；控件圆角偏方且存在散落的非 4px 栅格值（如 `9px`/`11px`/`22px`）。

### 1.2 Unslop 设计方向（Direction）

- **Product**：面向工程师的本地与远端多智能体工作流编排、审批与执行桌面工作台。
- **Character**：沉静、温润、精确（calm, tactile, exact）。
- **World**：精密桌面乐器与现代活页工作簿——低饱和中性石墨/暖纸底座之上，托起一张张边界柔顺、留白克制的圆角工作纸页（Sheet），外壳始终安静，让视觉注意力停留在工作流、对话与代码本身。
- **Moments**：① 工作流画布中柔和流畅的曲线连接与活跃节点聚焦环；② 会话流中的代码 Diff 审批卡片与运行态节点进度。
- **Signature**：Kettu 式「底座托浮圆角纸页（Inset Rounded Sheet，`16px` 圆角 + `8px` 柔和间隙）」与「带 3px 柔环的 6px 圆形状态点」，贯穿侧栏会话、节点状态与 Sheet 标题。

### 1.3 核心交付目标

1. 彻底移除顶部菜单栏（`TitlebarMenuBar`）与全平台横贯顶栏（`WindowTitleBar` + `<TitlebarPortal>`）。
2. 全站升级为 Kettu 式「底座 + 独立圆角 Sheet」与统一的嵌套圆角风视觉体系（保留亮/暗双模式与全部 5 套主题预设）。
3. 去掉直来直去的 90° 折线与 16×16 实心尖三角箭头，改为平滑有机曲线 + 轻盈圆角微弧开放端头，同时清理界面其余冗余箭头。
4. 将「设置」改为独立的居中大圆角弹窗（`SettingsModal`），内部左侧纵向排列分类标签页，不打断背景页面上下文。
5. 资产中心（`MarketView`）与运维与度量（`OpsConsoleView`）同步采用清晰的左侧纵向分类导航栏，抽象统一的纵向 `<Tabs orientation="vertical" />` 原语。

---

## 二、窗口外壳与 Kettu 式圆角 Sheet 体系

### 2.1 窗口顶层壳层结构

```text
┌─────────────────────────────────────────────────────────────────────────┐
│ .zf-window-frame (统一底座色 --zf-bg-app，无全局横贯顶栏、无顶部菜单栏)    │
│  ┌─ .zf-sidebar (无右硬边框) ─┐  ┌────────── .zf-sheet (16px) ───────┐  │
│  │ .zf-sidebar-topbar (44px) │  │ .zf-sheet-header (44px, 可拖拽)    │  │
│  │  [mac红绿灯区] 品牌 [折叠] │  ├───────────────────────────────────┤  │
│  │                           │  │                                   │  │
│  │  [搜索命令          ⌘K]   │  │  主工作区内容                      │  │
│  │  · 运行态势               │  │                                   │  │
│  │  · 助手              15   │  │  双栏工作台（会话 / 编排 / 助手）   │  │
│  │  · 决策收件箱         5   │  │  为两张并排 16px 圆角 Sheet，       │  │
│  │  · 运维与度量             │  │  中间 8px 透明缝隙 + 悬停居中握把   │  │
│  │  · 编排工坊               │  │                                   │  │
│  │  · 资产中心               │  │                                   │  │
│  │  [项目与会话列表]         │  │                                   │  │
│  │  [远程连接] [设置]        │  └───────────────────────────────────┘  │
│  └───────────────────────────┘                                         │
└─────────────────────────────────────────────────────────────────────────┘
```

### 2.2 下线与新增的壳层原语

- **移除文件/原语**：
  - 删除 `apps/desktop/src/components/TitlebarMenuBar.tsx` 及其样式（`.zf-window-menubar-row`、`.zf-menubar*`）。
  - 删除 `apps/desktop/src/components/WindowTitleBar.tsx` 及其全宽顶栏样式（`.zf-titlebar*`）。
  - 删除 `apps/desktop/src/components/ui/TitlebarSlot.tsx`（`<TitlebarPortal>` / `<TitlebarSlotProvider>` / `useTitlebarSlot`），并在 `components/ui/index.ts` 移除导出。
- **新增共享原语**：
  - `apps/desktop/src/components/ui/WindowChrome.tsx`：
    - `useWindowDragHandlers()`：封装非交互区域单击 `startDragging()`、双击 `toggleMaximize()` 的 Tauri 拖拽兜底逻辑（保留交互元素过滤白名单）。
    - `<WindowControls />`：仅在非 macOS（Windows / Linux）渲染的极简最小化/最大化/关闭三键组（固定圆角微按钮，宽 `108px`，高 `32px`），由窗口壳层固定悬置于右上角安全位（`position: absolute; top: 14px; right: 14px; z-index: 50`）。
  - `apps/desktop/src/components/ui/Sheet.tsx`：
    - `<Sheet>`：Kettu 式圆角纸页容器（`border-radius: var(--zf-radius-sheet)`、`background: var(--zf-bg-surface)`、`border: 1px solid var(--zf-border-subtle)`、`overflow: hidden`、`display: flex; flex-direction: column`）。
    - `<SheetHeader>`：统一 `44px`（紧凑模式 `40px`）高的圆角 Sheet 顶部栏，自带 `data-tauri-drag-region` 与 `useWindowDragHandlers()`，左右槽位清晰，底部极细 `1px solid var(--zf-border-subtle)` 分隔线（可选 `borderless`）；提供 `reserveWindowControls?: boolean` 属性（单 Sheet 页面传 `true`，双 Sheet 页面仅当前处于最右侧的 Sheet 传 `true`，如会话页右侧浏览器收起时自动回落到左侧对话 Sheet），在 `[data-os="windows"]` / `[data-os="linux"]` 下自动附加 `padding-right: 120px` 预留右上角三键空间，绝不遮挡按钮也不额外增加顶栏行数。
    - `<SheetSplitResizer>`：双 Sheet 并排工作台的 `8px` 拖拽缝隙组件（透明基底，悬停/拖拽时居中显现 `3px × 32px` 圆角胶囊握把指示条，替代原 0px 贴边发丝线 `.zf-split-resizer`）。

### 2.3 跨平台窗口兼容与菜单能力收敛

- **macOS**：
  - 维持 `window_chrome.rs` 的 `TitleBarStyle::Overlay` 与原生红绿灯位置（调整至 `(16.0, 20.0)` 精确对齐 `44px` 侧栏顶部行中心）。
  - **侧栏展开态**：`.zf-sidebar-topbar` 左侧留 `76px` 红绿灯安全区，紧接品牌图标/名称与右侧「收起侧栏」图标钮（`28×28px`，`8px` 圆角）。
  - **侧栏收起态**：侧栏收窄为 `60px` 图标轨，顶部留 `44px` 给红绿灯上方呼吸空间（或隐藏顶部品牌字只保留底部/轨道顶部图标），在右侧主工作区第一张 Sheet 的 `SheetHeader` 最左侧自动显现「展开侧栏」图标钮（`PanelLeftOpen`），彻底杜绝 macOS 红绿灯与侧栏展开钮/图标重叠。
  - Rust 侧 `src-tauri/src/menu.rs` 的系统级顶部应用菜单继续保留（仅服务 macOS 系统原生顶部栏与系统快捷键，应用窗口内无任何菜单栏）。
- **Windows / Linux**：
  - 保持 `decorations(false).shadow(true)` 无边框阴影窗口，彻底去除原 `.zf-window-menubar-row`。
  - 原 Windows 菜单栏中的所有动作确认均具备无损替代入口：
    - 「新建本地窗口」「远程连接」「添加项目」「切换明暗模式」「关于 ZeroFlow」补齐至 `CommandPalette`（`Ctrl+K`）；
    - 「设置」位于侧栏左下角与 `Ctrl+,`；
    - 「关于 ZeroFlow」与「初始化向导」位于设置弹窗左侧导航栏底部；
    - 编辑命令（撤销/重做/剪切/复制/粘贴/全选）继续由系统标准快捷键与右键上下文菜单提供。

### 2.4 各主视图的圆角 Sheet 排布映射

主内容容器 `.zf-main-stage` 统一设置 `padding: 8px 8px 8px 0`（紧凑模式 `6px 6px 6px 0`），侧栏右侧外边距 `8px` 与之呼应。所有页面均不再使用 `.is-flow-viewport` 的零留白贴边拼接：

| 页面视图 | Sheet 排布形态 | 工具栏/头部归位方式 |
| --- | --- | --- |
| 运行态势（`ControlTowerView`） | 单张全宽 `<Sheet>` | `SheetHeader`：左侧筛选分段 + 就绪状态点，右侧项目筛选、刷新与「启动工作流」 |
| 决策收件箱（`ApprovalCenterView`） | 单张全宽 `<Sheet>` | `SheetHeader`：返回按钮（若来自运行态势）、标题与待审计数、刷新 |
| 资产中心（`MarketView`） | 单张 `<Sheet>`（内含左侧纵向分类轨 + 右侧主内容区） | 右侧内容顶部 `SheetHeader`：当前分类标题、搜索与操作 |
| 运维与度量（`OpsConsoleView`） | 单张 `<Sheet>`（内含左侧纵向分类轨 + 右侧主内容区） | 右侧内容顶部 `SheetHeader`：当前分区标题与筛选/刷新/新建操作 |
| 扩展插件页（`tab === "plugin"`） | 单张全宽 `<Sheet>` | `SheetHeader`：扩展图标、标题、层标识与刷新按钮 |
| 会话工作台（`FlowDetailView` / `PlainChatView`） | 双 `<Sheet>` 并排（左对话 Sheet + `8px` `<SheetSplitResizer>` + 右内容浏览器 Sheet） | 对话 Sheet 顶部展示精简标题/状态/策略/操作（解决 1440px 溢出）；浏览器 Sheet 顶部为多文档标签栏 + 最大化/收起按钮 |
| 编排工坊（`WorkflowStudioView`） | 双 `<Sheet>` 并排（左画布 Sheet + `8px` `<SheetSplitResizer>` + 右属性检查器 Sheet） | 画布 Sheet 顶部为流程切换、新建、撤销重做、添加节点/布局与校验/试跑/发布（分组紧凑排布，1440px 不溢出）；属性 Sheet 顶部为 4 项分段切换 |
| 助手（`AssistantsView`） | 双 `<Sheet>` 并排（左会话列表 Sheet + `8px` `<SheetSplitResizer>` + 右群聊/单聊 Sheet） | 列表 Sheet 顶部放「助手」标题、状态点与「新建」下拉；对话 Sheet 顶部放当前助手/群聊标题与详情开关 |

---

## 三、设计令牌升级与 Unslop 视觉精修

### 3.1 嵌套圆角阶梯（`tokens.css`）

遵循 `inner = outer - padding`（最小不低于 `6px`）：

| 令牌 | 新值 | 适用范围 |
| --- | --- | --- |
| `--zf-radius-xs` | `6px` | 徽标 Badge、键帽 Kbd、微标签、开关滑块 |
| `--zf-radius-sm` | `8px` | 侧栏行、列表项、小按钮、分段滑块、纵向标签项、小图标按钮 |
| `--zf-radius-md` | `10px` | 标准按钮、输入框、选择器、分段外槽、画布控制条 |
| `--zf-radius-lg` | `14px` | 内容卡片、KPI 统计卡、拓扑节点卡片、审批卡、主题预览卡 |
| `--zf-radius-sheet` | `16px` | 主工作区圆角 Sheet、会话 Composer 悬浮输入盒、浮动菜单容器 |
| `--zf-radius-xl` | `16px` | 兼容现有大型面板引用（与 `--zf-radius-sheet` 对齐） |
| `--zf-radius-modal` | `18px` | 设置弹窗、居中 Modal 对话框 |
| `--zf-radius-pill` | `999px` | 圆形状态点、筛选 Chip、紧凑计数圆徽标 |

### 3.2 表面色阶与五套主题校准

- 保留全部 5 套主题预设（`graphite` / `indigo` / `zero-emerald` / `amber-studio` / `ocean-nord`）与亮/暗双模式，确保每个主题都具备清晰的「底座 < Sheet < 内嵌卡片 < 抬升态」四级明度阶梯：
  - **石墨暗色（默认）**：`--zf-bg-app: #0e0e10`、`--zf-bg-surface: #151517`（Sheet 主面）、`--zf-bg-card: #1b1b1e`（Sheet 内业务卡片）、`--zf-bg-elevated: #242428`、`--zf-bg-inset: #101012`（画布/输入槽底）。
  - **石墨亮色**：`--zf-bg-app: #f3f3f5`、`--zf-bg-surface: #ffffff`（纯白 Sheet 配 `--zf-shadow-sheet: 0 1px 2px rgba(0, 0, 0, 0.04)`）、`--zf-bg-card: #fafafa`、`--zf-bg-elevated: #ffffff`、`--zf-bg-inset: #f4f4f6`。
  - 其余 4 套主题保持各自的微妙世界色调，同步拉齐底座与 Sheet 的明度对比。
- 卡片令牌联动：`--zf-card-bg` 在 Sheet 内部指向 `--zf-bg-card`（或在浅色模式指向 `#ffffff` 配柔和边界），避免卡片与 Sheet 底色糊成一片。

### 3.3 Unslop 实景问题专项修复

1. **侧栏会话状态点重叠修复**：
   - 核查并修复 `.zf-session-row-main` / `.zf-session-dot` 的布局定位，确保状态点作为独立 `flex-shrink: 0` 占位列（固定 `14px` 槽宽），绝不与标题首字重叠。
   - 状态点升级为本设计的 Signature：6px 圆形实点 + `box-shadow: 0 0 0 3px <soft-color>` 柔环（运行中蓝环、待审琥珀环、返工紫环、失败红环）。
2. **侧栏计数徽标风格统一**：
   - 将「助手」的刺眼高饱和纯红大胶囊（`#d93025`）与「决策收件箱」的裸琥珀数字统一为克制的微圆角/圆胶囊计数标（`height: 18px; min-width: 18px; padding: 0 5px; border-radius: 999px; font-size: 11px; font-variant-numeric: tabular-nums`）：常规未读采用柔和暖橙/语义浅底配高对比文字（如 `var(--zf-warn-soft)` + `var(--zf-warn-fg)`），仅含 `@我` 强提醒时采用克制柔红语义色。
3. **运行态势（控制塔）精修**：
   - 将原先 4 列直角内切遥测条（`.zf-telemetry-strip`）拆分为 4 张独立的等高圆角统计卡（`display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 8px`，每张 `border-radius: var(--zf-radius-lg)`，仅呈现标签、大号等宽数字与简明副标）。
   - 移除工作流列表卡片行末冗余的 `进入 →` 按钮与箭头；整张卡片支持点击进入，悬停时柔和提亮背景与边界。
4. **4px 栅格与中文排版收敛**：
   - 清理 `layout.css`、`primitives.css`、`xyflow.css` 中非 4px 栅格的零星间距（如 `9px`/`11px`/`22px` → `8px`/`12px`/`24px`），保留控件内部 `2px` 微调。
   - 全站保持 `PingFang SC` / `Noto Sans SC` + `JetBrains Mono`、`line-break: strict`、`>= 11px` 字号底线、仅 `400`/`500`/`600` 字重、无斜体与全大写宽字距、统一动效曲线 `cubic-bezier(0.22, 1, 0.36, 1)` 且显式声明过渡属性。

---

## 四、去掉直来直去的箭头与折线（工作流曲线与画布重设计）

### 4.1 统一平滑有机曲线路由（`edgeRouter.ts` + `StudioFlowEdge.tsx`）

所有工作流画布共用一套平滑曲线生成算法（覆盖 `WorkflowStudioView`、`FlowTopologyGraph`、`WorkflowPreviewCanvas`、`GhostPlanGateEditor`）：

1. **常规前向连线（无中间节点阻挡）**：
   - 放弃 3 段 90° 正交折线，改用**三次贝塞尔平滑曲线（`buildSmoothBezierPath`）**：
     - 纵向 `TB`：起点 `(sx, sy)` 控制点 `(sx, sy + offset)`，终点 `(tx, ty)` 控制点 `(tx, ty - offset)`，其中 `offset = clamp(Math.abs(ty - sy) * 0.45, 36, 120)`；
     - 横向 `LR`：起点控制点 `(sx + offset, sy)`，终点控制点 `(tx - offset, ty)`，其中 `offset = clamp(Math.abs(tx - sx) * 0.45, 36, 120)`；
     - 当两端口主轴偏差 ≤ 2px 时直接绘制平滑直线段。
   - 效果：轻微水平错位的节点之间呈现柔和优雅的 S 形自然弧线，不再产生僵硬的锯齿状折角。
2. **绕障长边 / 返工回边 / 自环边**：
   - 保留 `edgeRouter.ts` 的智能外侧通道与多轨防碰撞计算（避免穿过其他节点卡片），将折角渲染半径从 `10px` 提升为 **大弧度圆润曲线（`borderRadius = 26`，并自动按相邻段长夹紧至 `min(26, d1 / 2, d2 / 2)`）**，使返工回边、跨层边和自环呈现舒展的轨道大圆弧。
   - 若预计算 ELK 路由点仅包含普通前向 3–4 点且中间无阻挡，优先升级为三次贝塞尔曲线，避免历史预计算正交折点继续画出硬直角。
3. **标签与 `+` 插入点精准贴合**：
   - 新增 `sampleCubicBezierPoint(p0, c1, c2, p3, 0.5)`，确保贝塞尔曲线的边标签与中点 `+` 插入按钮严格落在曲线中点，绝不漂移脱节。

### 4.2 轻盈圆角微弧开放端头（替换 `MarkerType.ArrowClosed`）

- 全面移除 4 个画布文件中全部 `markerEnd: { type: MarkerType.ArrowClosed, width: 16, height: 16 }` 的粗重实心尖三角箭头。
- 新增统一共享组件 `apps/desktop/src/components/studio/FlowEdgeMarkerDefs.tsx`，在 `App.tsx` 顶层挂载一份永不 `display: none` 的全局零尺寸 `<svg aria-hidden="true"><defs>...</defs></svg>`（避免 `WorkflowStudioView` 与 `FlowDetailView` 同时挂载且其一 `display: none` 时发生 SVG `url(#id)` 命中隐藏节点而端头消失的浏览器缺陷），按 `idle` / `active` / `done` / `warn` / `err` / `dynamic` / `accent` 语义着色：
  - 图形为 `8×8px` 的**圆角微弧开放 V 尖**（`M 1.5 1.5 Q 5.2 4 6.5 4 Q 5.2 4 1.5 6.5`，`fill="none"`，`strokeWidth="1.5"`，`strokeLinecap="round"`，`strokeLinejoin="round"`），轻盈圆润，无尖锐实心三角形压迫感；连线 `markerEnd` 统一引用 `url(#zf-edge-marker-<tone>)`。
  - 连线自身设置 `stroke-linecap: round`，常态 `1.5px` 低对比柔灰，选中/聚焦 `2px` 清晰高亮，运行中采用柔和流动虚线。
- 端口 Handle 调整为柔和圆点（`8px` 直径，贴合节点圆角边界），默认安静隐藏或低存在感，悬停/连线时柔和亮起。

### 4.3 画布节点、视野与界面其余箭头清理

- **节点卡片**：`.zf-topo-node`、`.zf-flow-node`、`.zf-studio-control-node` 统一 `--zf-radius-lg: 14px`；运行中与选中节点采用 Kettu 工作流图风格的清晰柔角聚焦环（`1.5px–2px` 语义色边框 + `0 0 0 3px` 轻晕）。
- **初始视野与浮动缩放栏**：优化画布 `fitView` 参数（`padding: 0.16`, `maxZoom: 1.05`, `minZoom: 0.6` 用于初始适配，手动仍可缩至 `0.25`），避免默认 43% 过小难以阅读；左下角控制条整合为紧凑圆角浮动胶囊工具条（`border-radius: var(--zf-radius-md)`）。
- **其余界面箭头清理**：
  - 随 `SheetHeader` 重构消除顶栏溢出，大幅减少 `[<]` / `[>]` 横向滚动箭头的出现（仅在极窄窗口兜底）；
  - 控制塔列表卡片去掉 `进入 →` 箭头；
  - 保留必要的手风琴/下拉细线 `Chevron`（`strokeWidth={1.5}`，平滑旋转）。

---

## 五、独立设置弹窗与纵向标签页架构

### 5.1 公共纵向标签页原语（`Tabs.tsx`）

扩展现有 `apps/desktop/src/components/ui/Tabs.tsx`：
- 新增 `orientation?: "horizontal" | "vertical"`（默认 `"horizontal"`，完全向后兼容）；
- 当 `orientation="vertical"` 时：
  - 容器设置 `aria-orientation="vertical"` 与 `.zf-tabs-vertical`，支持键盘 `ArrowUp` / `ArrowDown` 焦点切换；
  - 支持可选 `group?: string` 字段用于分组标题与分组间 `12px` 节奏间距；
  - 每项为全宽 `34px` 高、`border-radius: var(--zf-radius-sm)`（`8px`），左侧 `16px` 固定槽线性图标 + 标签名 + 右侧等宽计数（`.zf-tabular`）；选中态为圆角抬升底色（`--zf-bg-active` / `--zf-bg-surface`）+ 极细发丝描边。

### 5.2 独立设置弹窗（`SettingsModal.tsx`）

- **状态与路由改造（`App.tsx`）**：
  - `Tab` 类型移除 `"settings"`，新增 `settingsOpen: boolean` 与 `settingsSection: SettingsSection`。
  - 新增统一回调 `openSettings(section?: SettingsSection)`，用于侧栏左下角「设置」按钮、`⌘,` / `Ctrl+,` 快捷键、命令面板以及 `OpsConsoleView`、`AssistantsView`、`FlowDetailView`、`PlainChatView` 的设置跳转入口。
  - 打开设置弹窗**不触发 `runWithStudioGuard`**，背景页面与未保存的编排工坊草稿完整保留；支持 `Esc`、遮罩点击与右上角 `×` 关闭。
- **弹窗结构与样式**：
  - 新增 `apps/desktop/src/components/SettingsModal.tsx`（内部复用或取代原 `SettingsView.tsx` 内容，通过 Portal 渲染至 `document.body`，`z-index: var(--zf-z-modal)`）。
  - 尺寸：`width: min(1040px, 92vw)`，`height: min(760px, 86vh)`，`border-radius: var(--zf-radius-modal)`（`18px`），`overflow: hidden`，内部采用左右双栏 Flex/Grid：
    - **左栏（`.zf-settings-modal-nav`，`220px` 宽，视口 `< 820px` 时缩为 `180px`）**：
      - 底色 `--zf-bg-subtle`，右侧 `1px solid var(--zf-border-subtle)`；
      - 顶部「设置」标题 + 紧凑搜索输入框（实时过滤分类项，支持中英文名称与关键字如「主题」「模型」「Webhook」「插件」）；
      - 分组纵向 `<Tabs orientation="vertical">`：
        - **常规**：`外观与主题`（`appearance`）
        - **引擎**：`运行时`（`runtimes`，附 `就绪/启用` 计数）、`系统提示词`（`prompts`）
        - **集成**：`IM 通道与配对`（`channels`）、`系统扩展`（`extensions`，附数量）
      - 底部次级操作区（极细上分隔线）：`初始化向导`（点击关闭设置并打开 `OnboardingWizardModal`）、`关于 ZeroFlow`（点击打开 `AboutModal`）。
    - **右栏（`.zf-settings-modal-content`，`flex: 1; min-width: 0`）**：
      - 顶部轻量标题栏（当前分区名称 + 简短说明 + 右上角悬浮 `28×28px` 圆角关闭按钮 `×`）；
      - 独立垂直滚动区（`overscroll-behavior: contain`，`padding: 20px 24px`）；
      - **外观与主题区**：主题预设卡片改为均衡自适应网格（`grid-template-columns: repeat(auto-fit, minmax(140px, 1fr))`，在标准弹窗宽度下 5 套主题单行整齐排列或 3+2 均衡排布，彻底消除 4 列单卡孤儿行）；快捷键速查以柔和圆角信息条位于底部；
      - **子模块嵌入式适配**：`RuntimesView`、`PromptOverridesPane`、`ChannelSettingsPane`、`PluginsView` 增加 `embedded?: boolean`（或通用 `.zf-settings-modal-content` 作用域样式），收敛外层冗余卡片边框与撑满视口高度规则，保证在弹窗内部滚动顺畅。
- **嵌套子 Modal 层级保障**：
  - `PluginsView` 等设置子页面内部可能打开二级 `<Modal>`（如安装插件确认、Bundle 导出/切换弹窗）。将通用 `<Modal>` 统一改用 `createPortal(..., document.body)` 渲染，按挂载顺序自然覆盖在先挂载的 `SettingsModal` 之上，同时确保 `Esc` 键只关闭最顶层弹窗（维护轻量弹窗栈或捕获阶段检查顶层 dialog），杜绝按一次 `Esc` 同时关掉两层弹窗的问题。

### 5.3 资产中心与运维与度量的纵向分类导航

- **资产中心（`MarketView.tsx`）**：
  - 整页为一张 `<Sheet>`，内部采用左右结构：
    - 左侧 `180px` 纵向分类轨（`.zf-view-rail`）：复用 `<Tabs orientation="vertical">` 列出 `工作流`、`智能体`、`技能库`、`MCP`、`模板`、`资产包` 及计数；
    - 右侧为主体工作区（含简洁 `SheetHeader` 与各分类原有的列表/详情分栏）。
- **运维与度量（`OpsConsoleView.tsx`）**：
  - 整页为一张 `<Sheet>`，内部同样采用左右结构：
    - 左侧 `180px` 纵向分类轨（`.zf-view-rail`）：复用 `<Tabs orientation="vertical">` 列出 `运行健康`、`Worktree`、`工程度量`、`审计与演化`、`IM 告警通知` 及计数；
    - 右侧顶部 `SheetHeader` 承接各分区的项目选择器、分支输入、刷新按钮或「新建告警规则」按钮，主体区展示对应运维内容。
- **保持横向的局部切换**：会话页右侧多文档内容浏览器标签栏（画布 / 文件 / Diff / 终端）、编排工坊属性面板的 4 项紧凑分段（属性 / 流程 / 内嵌文件 / YAML）、卡片内部轻量分段筛选器保持紧凑横向，避免过度纵置压缩横向工作空间。

---

## 六、规范同步与验收标准

### 6.1 仓库规范同步

- 同步更新 `AGENTS.md` 第五、六、八节：将原「独立卡片页 vs 全贴边无缝工作台 + `<TitlebarPortal>` 顶栏融合」的旧约束更新为新的「Kettu 式底座 + 独立圆角 Sheet + 无顶部菜单栏 + 独立设置弹窗」规范，保持仓库规范文档为唯一真相源。

### 6.2 静态检查与构建验收

1. 前端类型检查与生产构建：`cd apps/desktop && npx tsc --noEmit && npm run build`（0 errors）。
2. Rust 侧校验（涉及 `window_chrome.rs` 红绿灯微调等）：`cargo check -p zeroflow-desktop`（0 errors, 0 warnings）。

### 6.3 浏览器双模式实景验收（`http://localhost:1420`）

在 `1440×900` 与 `1180×760` 视口下，分别于**暗色（石墨）**与**亮色（石墨 + 至少 1 套彩色主题如暖砂工坊）**模式逐一验证：

1. **窗口外壳与去顶栏**：无 Windows 菜单栏、无全局横贯顶栏、侧栏无硬右竖线；所有页面呈现清晰圆角 Sheet（`16px`）与 `8px` 柔和底座留白；双栏工作台（会话页 / 编排工坊 / 助手页）呈现两张并排圆角 Sheet 且拖拽顺滑。
2. **工具栏无溢出**：1440px 下编排工坊的「试跑」「发布」与会话页的状态控件完整可见，不触发 `>` 横向滚动截断。
3. **侧栏视觉修复**：选中会话时蓝色圆点与标题首字无重叠；未读与待审计数克制统一。
4. **工作流曲线与端头**：编排工坊、会话画布、资产预览画布均呈现平滑有机曲线与轻盈圆角微弧开放端头，无 90° 硬折线、无 16×16 实心尖三角，标签贴合曲线中点，节点默认视野清晰可读。
5. **独立设置弹窗与纵向标签**：点击左下角「设置」或按 `⌘,` 弹出居中 `18px` 圆角弹窗且背景会话不切换；左侧纵向 5 个分类切换顺畅、搜索过滤可用；主题预设无孤儿行；弹窗内打开 `PluginsView` 的二级子 Modal 时层级正确且 `Esc` 逐层关闭；「关于 ZeroFlow」与「初始化向导」入口正常。
6. **资产中心与运维与度量纵向导航**：两页均以圆角 Sheet + 左侧 `180px` 纵向分类栏呈现，各分区数据与操作按钮工作正常。
7. **控制台与代码卫生**：浏览器控制台 0 未捕获 JS / React 错误；无 `< 11px` 字号、无新增硬编码色值、无 `transition: all`；所有新增/修改代码注释使用中文。

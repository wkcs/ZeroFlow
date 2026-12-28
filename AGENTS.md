# AGENTS.md — ZeroFlow 开发与 Modern UI 设计规范

本文件定义了 ZeroFlow 仓库的协作约定、工程红线与桌面端 Modern UI 设计规范。所有后续功能开发、界面改造与代码审查均应严格遵守。

---

## 一、项目概述与工程红线

- **技术架构**：Rust Workspace（`zf-contracts`、`zf-engine`、`zf-orchestrator`、`zf-store`、`zf-workbench` 等）+ Tauri v2 + React 19 + TypeScript + Vite（桌面端位于 `apps/desktop/`）。
- **语言规范**：
  1. 对话交流、文档与设计说明统一使用**中文**。
  2. 新增或修改的代码注释统一使用**中文**。
- **React Hooks 铁律**：严禁在任何提前 `return` 语句之后调用 `useState`、`useMemo`、`useCallback`、`useEffect` 等 Hook，避免条件渲染导致白屏崩溃。
- **Git 约定**：未经用户明确要求，不要主动执行 `git push`。提交前先确认 `git status`，避免把无关草稿或临时文件混入同一笔提交。
- **Windows 子进程拉起红线（杜绝黑色命令行弹窗）**：release 版桌面端是无控制台的 GUI 进程，在 Windows 上用 `Command` 拉起 `git` / `cmd` / 运行时 CLI 等控制台程序时，若不带 `CREATE_NO_WINDOW`，系统会为每个子进程弹出黑色命令行窗口（长驻子进程期间一直停留）；该标志**不会向孙进程传递**，所以每个拉起点都必须单独设置。
  1. 同步拉起（`std::process::Command`）统一通过 `zf_vault::proc::hidden_command(program)` 构造，禁止直接 `Command::new`；
  2. 异步拉起（`tokio::process::Command`）统一在构造后调用 `zf_runtime_kit::proc::configure_isolated_command`，或在 `#[cfg(windows)]` 块内设置 `cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW)`；
  3. 每个拉起点（含 `.output()` / `.spawn()` / `.status()`）都要设置，仅测试代码（`#[cfg(test)]`）可豁免；
  4. 该问题只在 release 安装包下可见（debug 版桌面端自带控制台，子进程会继承），macOS / Linux 开发期无法复现，新增子进程调用后必须按本条自查。

---

## 二、Modern UI 设计方向（Direction）

ZeroFlow 是一款面向工程师的**沉静精密的工程工作流调度台**，参考 Codex 与 T3 Code 的桌面产品质感，而非花哨的营销页。

- **产品定位**：本地/远端多智能体工作流编排、审批与执行工作台。
- **气质关键词**：沉静、精密、克制、信息密度清晰、长期注视不疲劳。
- **世界与材质**：精密仪器与现代开发者工具——低饱和中性石墨色阶、发丝线层级、局部高对比度内容（工作流拓扑图、Diff、对话流、终端）。
- **唯一视觉焦点原则**：界面外壳（侧栏、顶栏、表单、按钮、边框）保持安静；色彩与视觉丰富度只留给**真实内容与语义状态**（节点状态、Diff 增删、运行中提示、图表主序列）。

### 严禁出现的 AI Slop 反模式

- 禁止紫蓝/彩虹渐变背景、渐变文字、发光阴影（colored glow）、霓虹描边、毛玻璃光球（glossy blobs）。
- 禁止在标签、标题、按钮前堆砌装饰性 Emoji（统一使用 `lucide-react` 线性图标）。
- 禁止感叹号文案、迎宾口号（如「欢迎回来！」「立即解锁」）、无意义的 `PRO` / `New` / `Beta` 闪烁徽章。
- 禁止在所有卡片内随意塞入毫无意义的小火花图或装饰性图标。

---

## 三、三层 Design Tokens 与主题规范

**唯一真相源**：[tokens.css](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/apps/desktop/src/styles/tokens.css)（含 Primitive / Semantic / Density 三层令牌，以及 `codex` / `t3-violet` 等多套主题与亮/暗双模式）。

- **严禁硬编码**：业务 CSS（`layout.css`、`primitives.css`、`xyflow.css`）及 TSX 内联样式中**禁止硬编码**色值（`#hex` / 语义 `rgba(...)`）与阴影（`rgba(15, 23, 42, ...)`），统一引用 CSS 变量（`--zf-bg-*`、`--zf-border-*`、`--zf-text-*`、`--zf-accent*`、`--zf-ok/warn/err/info/dynamic*`、`--zf-shadow-*`）。
- **文本三级层级**：仅使用 `--zf-text-primary`（主标题/正文）、`--zf-text-secondary`（次要信息）、`--zf-text-muted` / `--zf-text-faint`（辅助说明/时间/占位），不要发明散落的中间灰。
- **暗色主题层级法则**：暗色模式下**依靠表面色阶（`app` < `canvas` < `surface` < `elevated`）与发丝线（`--zf-border-subtle` / `--zf-border-default`）建立景深**，`--zf-shadow-sm` 保持 `none`；仅悬浮对话框、弹出菜单、抽屉与 Modal 使用 `--zf-shadow-md` / `--zf-shadow-lg`。
- **对比度底线**：所有强调按钮必须同时配对 `background: var(--zf-accent)` 与 `color: var(--zf-accent-fg)`（切勿写死 `color: #ffffff`，否则暗色石墨主题下白底白字不可见）。正文与交互文字对比度 ≥ `4.5:1`。
- **语义色克制**：绿色（`ok`）、琥珀（`warn`）、红色（`err`）、蓝色（`info`）、紫色（`dynamic`）仅用于表达真实状态含义，不使用在无意义的装饰元素上。

---

## 四、排版与中文（CJK）规范

- **字体栈**：中文优先无衬线（`--zf-font-sans`：`PingFang SC`, `Noto Sans SC`, `Hiragino Sans GB`, `Microsoft YaHei`, `Inter`）搭配等宽数字与代码字体（`--zf-font-mono`：`JetBrains Mono`, `Cascadia Code`, `SFMono-Regular`）。
- **字号阶梯与最小底线**：
  - 使用令牌 `--zf-text-2xs`（`11px`）、`--zf-text-xs`（`12px`）、`--zf-text-sm`（`13px`）、`--zf-text-base`（`14px`）、`--zf-text-md`（`15px`）、`--zf-text-lg`（`18px`）、`--zf-text-xl`（`24px`）。
  - **严格底线**：全站禁止低于 `11px` 的字号（禁止 `10px`、`10.5px`），确保中文笔画密集字符清晰可读。
- **字重与样式**：
  - 仅使用 `400`（正文）、`500`（标签/列表项/按钮）、`600`（标题/强强调）；禁止 `700`–`900` 粗黑标题。
  - **禁止斜体**（`font-style: italic`）与大字距全大写标签（`text-transform: uppercase`）。
- **排版细节**：
  - `html` 显式声明 `lang="zh-Hans"` / `en`，全局启用 `line-break: strict;`，标题启用 `text-wrap: balance;`。
  - 所有计数器、耗时、指标、版本、表格数字必须添加 `.zf-tabular`（`font-variant-numeric: tabular-nums`），避免实时刷新抖动。
  - 中文与按钮/标签文案简洁直接，不使用句末句号；多句说明段落保留规范中文全角标点。加载态统一使用省略号 `…`（如「加载中…」「保存中…」）。

---

## 五、间距、圆角与桌面端布局规范

- **严格 `4px` 栅格**：所有 `margin`、`padding`、`gap`、固定行高优先取 `4px` 的倍数（控件内部微调允许 `2px`）。
- **紧凑桌面密度令牌**：
  - 舒适模式（默认）：`--zf-content-pad: 8px`，`--zf-gap: 8px`，`--zf-card-pad: 16px`，`--zf-titlebar-h: 44px`，`--zf-sidebar-w: 256px`。
  - 紧凑模式（`[data-density="compact"]`）：`--zf-content-pad: 6px`，`--zf-gap: 6px`，`--zf-card-pad: 12px`，`--zf-titlebar-h: 40px`。
- **嵌套圆角法则**：内圆角 = 外圆角 - 间距（最小 `4px`）。面板 `--zf-radius-xl`（`16px`）> 卡片 `--zf-radius-lg`（`12px`）> 控件/输入框 `--zf-radius-md`（`8px`）> 小徽标 `--zf-radius-sm`（`6px`）/ `--zf-radius-xs`（`4px`）。不要把所有控件做成胶囊（pill）。
- **两类页面布局严格区分（关键设计原则）**：
  1. **独立圆角卡片页（默认）**：运行态势、决策收件箱、运维与度量（运行健康 / Worktree / 工程度量 / 告警通道）、资产集市、设置（外观 / 运行时 / 智能体 / Skills / MCP / 插件）。
     - 保持独立圆角 `<Panel>` 卡片层次，四周使用紧凑外留白 `var(--zf-content-pad)`（`8px`），卡片之间使用 `var(--zf-gap)`（`8px`）。
     - **不要**擅自把卡片页面改造成平铺贴边线条切割，避免视觉僵硬及跨面板十字线错位。
     - 取消无意义的 `1360px` 居中窄宽限制，宽屏下铺满可用工作区宽度（无两侧大片空白）。
  2. **全贴边无缝工作台（仅限两处）**：**项目会话页（`flow`）** 与 **编排工坊（`studio`）**，通过 `.zf-content-viewport.is-flow-viewport` 实现 `padding: 0; gap: 0; overflow: hidden;`。
- **像素级分割线对齐法则**：
  - 涉及顶栏与下方分栏共享同一条垂直线的页面（品牌栏/侧栏、会话页内容浏览器、编排工坊属性看板）：
    1. `.zf-titlebar-brand-slot` 必须 `height: 100%; border-right: 1px solid var(--zf-border-subtle);`，与 `.zf-sidebar` 的 `border-right` 精确对齐（禁止把边框放到相邻容器的 `border-left`）。
    2. 全贴边工作台的拖拽分隔条 `.zf-codex-resizer` 必须保持 **`0px` 净布局宽**（`flex: 0 0 0px; width: 0; margin: 0;`），拖拽热区由 `::after` 承担，发丝线由 `::before`（`left: 0; width: 1px;`）绘制，确保与顶栏 `border-left` 严格 **0px 偏移**。
    3. 独立卡片页（如资产集市 `.zf-market-split`）的 `.zf-codex-resizer` 使用透明 `var(--zf-gap)` 宽度间隙，仅在悬停/拖拽时居中显现 `2px` 强调线。
    4. 所有 JS 计算的动态分栏宽度必须经过 `Math.round(...)` 取整，防止亚像素舍入误差。
- **顶栏融合与原生拖拽双保险**：
  - 各页面顶部工具栏通过 `<TitlebarPortal>` 融入原生窗口顶栏。
  - Tauri v2 的 `data-tauri-drag-region` 仅判断命中元素自身（不向上冒泡），因此所有顶栏空白布局容器（`PageHeader` 的 `.zf-view-header` / `.zf-view-title-group` / `.zf-view-actions`、工坊工具栏、浏览器 `.zf-browser-tabbar` / `.zf-browser-tablist` 等）必须显式标注 `data-tauri-drag-region`；设置页 `.zf-settings-tabs-bar` 保持 `width: fit-content;` 以释放右侧可拖拽空白。
  - [WindowTitleBar.tsx](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/apps/desktop/src/components/WindowTitleBar.tsx) 保留非交互区域 `onMouseDown` 统一兜底（单击 `startDragging()`、双击 `toggleMaximize()`）。

---

## 六、公共组件库与交互组件规范

所有界面必须优先复用 `apps/desktop/src/components/ui/` 中的统一组件，禁止各页面各自造风格：

- **禁止原生 `<select>`**：全部使用基于 Portal 定位的 `<Select>` 组件（解决 macOS WKWebView 下覆盖触发框、位置跳动与外部点击不收起问题）。
- **浮层与菜单**：`<Popover>` / `<DropdownMenu>` / `<Modal>` 统一通过 Portal 渲染，层级严格遵循 `--zf-z-dropdown (60) < --zf-z-modal (80) < --zf-z-popover (100) < --zf-z-toast (140)`。
- **列表项边界**：在卡片底色容易与列表项混淆的主从分栏中（如资产集市、告警通道），使用 `<ListItem bordered>` 确保每张列表卡片边界清晰。
- **图标规范**：统一使用 `lucide-react`，常规尺寸 `13px`–`16px`，统一 `strokeWidth={1.5}`，颜色继承文字语义角色，不给图标滥涂彩虹色。
- **运行时与模型友好名称展示规范（强制）**：
  - 凡在桌面端界面（列表、选择器、徽标、时间线分割线、工程度量、抽屉摘要等）展示运行时或模型名称时，**严禁直接裸露原始 `runtime_id` / `model_id`**（如 `magpie/qoder/dfmodel`、`grok-build`）。
  - 统一通过 [runtimeDisplay.ts](file:///Volumes/nick-disk/projects/Zero-win/ZeroFlow/apps/desktop/src/utils/runtimeDisplay.ts)（`resolveRuntimeDisplayName` / `resolveModelDisplayInfo` / `resolveModelDisplayName`）从 `runtimeConfigs` 反查 `rt.display_name` 与 `rt.scan?.models[].display_name`，仅在扫描缓存未命中时回退显示原始 ID。
  - **字体与悬浮提示配套**：命中友好展示名时使用常规无衬线字体（`--zf-font-sans`），仅回退原始 ID 时使用等宽字体（`mono` / `--zf-font-mono`）；当友好展示名与原始 ID 不同时，必须在 `title` 中保留 `友好名 (原始ID)` 以便排查。
- **编排工坊与内置工作区**：
  - 编排助手入口为画布右下角悬浮智能体气泡（`.zf-studio-copilot-fab`），`<MiniMap />` 位于 `top-right` 避免遮挡。
  - 悬浮对话窗口直接复用 `T3MessagesTimeline` 与 `ChatComposer`，后端运行于 ZeroFlow 专用内置工作区 `$ZEROFLOW_HOME/studio_workspace/`，自带内置技能 `builtins/skills/zf-workflow-studio/`。

---

## 七、动效、滚动与可访问性规范

- **动效克制**：禁止 `transition: all`，必须显式列出过渡属性（如 `background-color`、`border-color`、`opacity`、`transform`）；持续时间控制在 `120ms–200ms`，曲线统一使用 `var(--zf-ease)`；必须保留 `@media (prefers-reduced-motion: reduce)` 支持。
- **原生滚动隔离**：桌面端细指针环境启用 `@media (pointer: fine) { html { overscroll-behavior: none; } }`；所有弹窗、抽屉、浮层与滚动面板主体设置 `overscroll-behavior: contain;`。
- **交互响应与焦点**：
  - 所有纯图标按钮（`size="icon"` / `icon-sm` / `icon-md`）必须同时提供 `title` 与 `aria-label`。
  - 严禁裸 `outline: none`；凡自定义抑制原生轮廓的控件，必须配套可见的 `:focus-visible` 样式（`--zf-focus-ring` 或 `--zf-accent-border`）。
  - 交互控件设置 `touch-action: manipulation;`。
  - 异步或危险操作必须有明确的加载态、禁用态、确认弹窗或撤销机制（如编排工坊应用提案支持 Undo）。

---

## 八、UI 改动验收清单

每次完成前端或样式调整后，必须按顺序验证：

1. **类型检查与构建**：`cd apps/desktop && npx tsc --noEmit && npm run build`（0 errors）。
2. **Rust 侧同步校验**（若涉及命令/协议/后端）：`cargo check -p zf-workbench -p zeroflow-desktop`（0 errors, 0 warnings）；若新增了任何子进程拉起点，核查其已按「Windows 子进程拉起红线」设置 `CREATE_NO_WINDOW`。
3. **浏览器实景核查（`http://localhost:1420`）**：
   - 核查暗色与亮色双模式下的对比度（尤其强调按钮、悬浮气泡、选中态与边框）。
   - 核查卡片页 `8px` 外留白与 `8px` 间距、以及会话页/编排工坊 3 处顶栏十字交界点 **`0px` 偏移**。
   - 核查控制台无未捕获 JS / React 错误。
   - 核查未引入低于 `11px` 的字号、硬编码色值或 `transition: all`。
   - 核查所有展示运行时与模型的位置均已映射友好名称（未裸露原始 `runtime_id` / `model_id`）。

# ZeroFlow 全局上下文右键菜单设计规格

- **日期**：2026-12-28
- **状态**：已确认设计，待规格复核
- **范围**：ZeroFlow 桌面端（`apps/desktop`）全站应用内自绘右键菜单系统

---

## 1. 背景与目标

ZeroFlow 桌面端包含侧边栏项目管理、多智能体会话流、内容浏览器（标签页/文件树/内嵌终端/拓扑画布）与编排工坊等多个密集工程界面。当前应用未接管全局右键菜单，用户在任意区域右键只能看到浏览器/WebView 默认菜单，既不符合桌面端精密工具的质感，也缺少围绕当前对象与选区的快捷操作。

本设计的目标是建立一套**全局统一、声明式分层、主题一致**的应用内自绘右键菜单系统，满足以下要求：

1. **视觉与平台一致性**：复用 ZeroFlow 现有 Portal 浮层与三层 Design Tokens（暗/亮双模式、多主题、图标、跨平台快捷键提示、危险项语义色、纯浏览器预览兼容）。
2. **位置与内容双重感知**：根据右键落点所在的业务区域（侧边栏、内容浏览器、文件树、终端、编排工坊、拓扑画布）及当前选中内容（文本选区、输入框、超链接、代码块）动态组合菜单项。
3. **开发调试友好**：普通右键由 ZeroFlow 接管；按住 `Shift + 右键` 直接放行浏览器/WebView 原生菜单（便于调试「检查元素」）。
4. **低侵入与高可扩展**：全局仅挂载单一菜单浮层实例，业务组件通过轻量声明式接口贡献上下文条目，无需重复实现定位、防溢出、键盘导航或互斥关闭。

---

## 2. 整体架构（方案 A：声明式分层注册 + 全局统一捕获中心）

### 2.1 新增模块划分

在 `apps/desktop/src/components/context-menu/` 下拆分为 4 个职责单一的模块，并在 `index.ts` 统一导出：

1. **`types.ts`**：定义核心类型与事件挂载辅助工具。
   - `ContextMenuItem`：
     - `id: string`
     - `label: string`
     - `icon?: ReactNode`
     - `shortcut?: string`（通过 `formatModCombo` / `formatShortcut` 跨平台生成，渲染时加 `.zf-tabular`）
     - `danger?: boolean`
     - `disabled?: boolean`
     - `hidden?: boolean`
     - `onSelect: () => void | Promise<void>`
   - `ContextMenuSection`：
     - `id: string`
     - `items: ContextMenuItem[]`
   - `ContextMenuContribution`：
     - `priority?: number`（默认 `0`；值越大越靠前，同优先级按 DOM 冒泡从内到外顺序排列）
     - `sections: ContextMenuSection[]`
     - `replaceEditSection?: boolean`（默认 `false`；设为 `true` 时跳过全局编辑/选区段，适用于 xterm.js 等自管选区的组件）
     - `suppressFallback?: boolean`（默认 `true`；命中专属区域时默认不拼接空白区兜底项）
   - `attachContextMenu(event, contribution)`：基于 `WeakMap<Event, ContextMenuContribution[]>` 将贡献挂载到原生 `MouseEvent`（兼容 React `SyntheticEvent.nativeEvent` 与原生 `MouseEvent`），不调用 `stopPropagation()`，避免截断父级容器或全局内容解析。
2. **`resolveGlobalSections.ts`**：纯函数式全局内容解析与分组归并引擎。
   - 输入：右键事件目标快照（`target`、可编辑元素与只读/禁用/选区信息、页面选区文本及选区是否关联点击目标、最近超链接、最近代码块）、冒泡收集到的 `contributions`、全局动作与 i18n 文案回调。
   - 输出：最终经过过滤（移除 `hidden` 项与空分组）、去重、排序后的 `ContextMenuSection[]`。
   - 分组顺序严格固定：
     1. **命中对象的专属操作**（来自 `contributions`，按优先级降序、同级从内到外）
     2. **内容感知操作**（输入框编辑 / 页面文本选区 / 超链接 / 代码块；若任一 contribution 声明 `replaceEditSection: true` 则跳过输入框编辑与页面选区段）
     3. **全局空白兜底操作**（仅在无任何专属区域抑制且无内容段时展示）
3. **`ContextMenuSurface.tsx`**：Portal 渲染的菜单面板组件。
   - 挂载到 `document.body`，使用 `position: fixed`，`z-index: calc(var(--zf-z-popover) + 20)`（高于 Modal 与 Popover，低于 Toast）。
   - **视口边界钳制与自动翻转**：初始按 `(clientX, clientY)` 定位，经 `useLayoutEffect` 与 `ResizeObserver` 实测真实宽高；当右边缘超出 `window.innerWidth - 8` 时向左翻转，当下边缘超出 `window.innerHeight - 8` 时向上翻转，并钳制在 `[8, viewport - size - 8]` 内，所有坐标经 `Math.round` 取整。
   - **焦点与选区保护**：菜单项按钮统一绑定 `onMouseDown={(e) => e.preventDefault()}`，避免点击瞬间清除当前页面选区或使输入框失焦。
   - **键盘无障碍**：容器设置 `role="menu"`，选项设置 `role="menuitem"`，支持 `ArrowDown`、`ArrowUp`、`Home`、`End`、`Enter`/`Space` 与 `Escape`。
   - **自动关闭触发条件**：点击菜单外部（`pointerdown` 捕获）、窗口 `blur`、外部容器 `scroll`（菜单内部滚动不关闭）、窗口 `resize`、`Escape` 键、以及再次触发右键。
4. **`ContextMenuProvider.tsx`**：挂载于 `App.tsx` 根部的唯一 Provider。
   - 在 `document` 冒泡阶段监听 `contextmenu`：
     - 若 `e.shiftKey` 为 `true`，立即 `return`，原样放行原生菜单。
     - 否则 `e.preventDefault()`，调用 `closeAllPopovers()` 关闭其他已展开的下拉/浮层，读取 `WeakMap` 中的局部贡献，采集当前焦点与选区快照，经 `resolveGlobalSections` 计算最终分组；若最终分组非空则弹出菜单。
   - 维护轻量级上下文桥接：
     - `registerQuoteToChatHandler(handler)` / `useRegisterQuoteToChatHandler(handler)`：供活跃会话页 `FlowDetailView` 注册「引用到当前对话」回调。
     - `copyTextWithFeedback(text, successMessage, failMessage)`：优先使用 `navigator.clipboard.writeText`，失败时回退临时 `textarea + document.execCommand('copy')`，并通过 `toast` 提供简洁反馈。

### 2.2 与现有 Popover 互斥

在 `apps/desktop/src/components/ui/Popover.tsx` 中导出 `closeAllPopovers(): void`，遍历模块级 `openPopoverStack` 关闭所有已打开浮层。`ContextMenuProvider` 在打开右键菜单前调用该函数，确保全局任意时刻不会同时出现右键菜单与普通下拉框重叠。

---

## 3. 各上下文区域菜单项清单

所有菜单项均映射到现有真实功能，严禁占位按钮；不可用操作按规则置灰（`disabled`）或按条件隐藏（`hidden`）。

### 3.1 全局基础编辑与内容上下文

| 命中情境 | 菜单分组与条目 | 行为与启用条件 |
| --- | --- | --- |
| **可编辑控件**（文本类 `<input>`、`<textarea>`、`contenteditable`） | 组 1：`撤销` (`⌘ Z`)、`重做` (`⇧ ⌘ Z`)<br>组 2：`剪切` (`⌘ X`)、`复制` (`⌘ C`)、`粘贴` (`⌘ V`)<br>组 3：`全选` (`⌘ A`) | 打开菜单前快照输入元素与选区起止；只读或禁用时禁用撤销/重做/剪切/粘贴；无选区时禁用剪切/复制；执行前恢复聚焦与选区并复用编辑命令链路 |
| **非编辑区文本选区** | `复制选中内容` (`⌘ C`)<br>`引用到当前对话`（仅活跃会话页显示） | 当 `window.getSelection()` 存在非空文本时展示；「引用到当前对话」将选区按 Markdown `> ...` 块追加至 `ChatComposer` 草稿并聚焦 |
| **超链接**（`a[href]`） | `在默认浏览器中打开`<br>`复制链接地址` | 仅针对 `http://`、`https://`、`mailto:` 协议生效；打开调用 `api.openExternalUrl` |
| **代码块**（`.zf-code-block` / `pre`） | `复制代码` | 提取代码块纯文本内容（优先取 `<code>` 文本，排除复制按钮等工具栏文字） |
| **页面空白区兜底** | 组 1：`打开命令面板…` (`⌘ K`)、`刷新当前视图`<br>组 2：`切换侧边栏` (`⌘ B`)、`切换明暗模式` (`⇧ ⌘ L`)、`打开设置…` (`⌘ ,`) | 仅在未命中专属区域且无上述内容段时展示 |

### 3.2 侧边栏：项目与会话条目（`App.tsx`）

- **项目行（展开态 `.zf-project-row` 与折叠态项目按钮）**
  - 组 1：`新建会话…`、`展开会话列表` / `收起会话列表`（折叠态侧栏隐藏）
  - 组 2：`项目配置…`、`复制项目路径`
  - 组 3：`移除项目…`（`danger: true`，打开二次确认弹窗，复用工作区移除接口，绝不静默删除）
- **会话行（`.zf-session-row`）**
  - 组 1：`打开会话`（已处于当前会话时禁用）、`归档会话` / `取消归档`
  - 组 2：`复制会话标题`、`复制会话 ID`
  - 组 3：`删除会话…`（`danger: true`，复用现有带运行中风险提示的删除确认弹窗）

### 3.3 内容浏览器与终端

- **内容浏览器标签页（`ContentBrowserTabBar` + `FlowDetailView`）**
  - 组 1：`关闭标签页`（仅剩 1 个标签时禁用）、`关闭其他标签页`（无其他标签时禁用）、`关闭右侧标签页`（右侧无标签时禁用）
  - 组 2：`最大化内容浏览器` / `还原分屏`、`新建标签页`
  - 在 `FlowDetailView` 中补齐 `closeOtherBrowserTabs(tabId)` 与 `closeRightBrowserTabs(tabId)` 回调，批量关闭时自动清理被关闭终端标签对应的 PTY 会话并保持合法激活标签。
- **工作区文件树（`WorkspaceFileTreePane`）**
  - 文件行 / 搜索命中行：
    - 组 1：`打开文件`
    - 组 2：`复制相对路径`、`复制绝对路径`
  - 目录行：
    - 组 1：`展开目录` / `收起目录`、`刷新此目录`
    - 组 2：`复制相对路径`、`复制绝对路径`
  - 文件树面板容器（自动叠加在节点操作之后，或在文件树空白区单独展示）：
    - `显示隐藏文件` / `隐藏点文件`、`刷新文件树`
- **内嵌终端（`WorkspaceTerminalPane`，声明 `replaceEditSection: true`）**
  - 组 1：`复制`（调用 `term.getSelection()`，无选区时禁用）、`粘贴`（读取剪贴板并通过当前 PTY 或预览回调写入）、`全选`（`term.selectAll()`）
  - 组 2：`清屏` (`⌘ K`，调用 `term.clear()`)、`新建终端标签页`（存在 `onNewTerminal` 时显示）、`重启 Shell`

### 3.4 编排工坊与工作流拓扑画布

- **编排工坊（`WorkflowStudioView`）**
  - 节点右键（ReactFlow `onNodeContextMenu`）：触发时自动 `selectNode(node.id)`
    - 组 1：`进入子流程`（仅 `kind === "workflow"` 节点显示）、`编辑节点属性`、`复制节点 ID`
    - 组 2：`删除节点`（`danger: true`；只读内置模板或 `start`/`end` 控制节点禁用）
  - 连线右键（ReactFlow `onEdgeContextMenu`）：触发时自动 `selectEdge(edge.id)`
    - 组 1：`编辑连线属性`
    - 组 2：`删除连线`（`danger: true`；只读内置模板禁用）
  - 画布空白右键（ReactFlow `onPaneContextMenu`）：
    - 组 1：`返回上一级`（仅处于子流程内显示）、`添加任务节点`（只读禁用）、`添加子流程`（只读禁用）
    - 组 2：`自动拓扑布局`（只读禁用）、`适应画布视图`
    - 组 3：`撤销` (`⌘ Z`)、`重做` (`⇧ ⌘ Z`)
    - 组 4：`导出画布图片 (PNG)`
- **运行态工作流拓扑画布（`FlowTopologyGraph`）**
  - 节点右键（ReactFlow `onNodeContextMenu`）：
    - 组 1：`进入子流程`（`kind === "workflow"`）或 `查看节点轨迹`、`高亮聚焦节点`、`复制节点 ID`
    - 组 2：`中止该节点`（`danger: true`，仅节点处于运行中且提供了 `onInterruptNode` 时显示）
  - 画布空白右键（ReactFlow `onPaneContextMenu`）：
    - `返回上一级`（处于子流程作用域内显示）、`适应画布视图`、`导出画布图片 (PNG)`

---

## 4. 样式、i18n 与工程约束

### 4.1 视觉与样式（遵循 `AGENTS.md`）

- 在 `apps/desktop/src/styles/primitives.css` 中新增 `.zf-context-menu` 扩展样式，直接复用 `.zf-popover-surface`、`.zf-dropdown-panel`、`.zf-dropdown-list`、`.zf-dropdown-menu-item`、`.zf-dropdown-divider`。
- 全部使用 CSS 变量令牌（`--zf-bg-elevated`、`--zf-border-default`、`--zf-text-primary`、`--zf-text-muted`、`--zf-err-fg`、`--zf-err-soft`、`--zf-shadow-lg`、`--zf-z-popover`），**禁止硬编码颜色、禁止 `transition: all`、禁止低于 `11px` 字号**。
- 快捷键 meta 使用 `font-size: var(--zf-text-2xs)`（`11px`）与 `.zf-tabular`，与主标签保留至少 `16px` 间距。
- 图标统一 `lucide-react`、`size={13}`、`strokeWidth={1.5}`，无装饰性 Emoji。

### 4.2 国际化（i18n）

- 在 `apps/desktop/src/i18n/messages/zh-Hans.ts` 与 `apps/desktop/src/i18n/messages/en.ts` 中新增 `ctx.*` 命名空间文案，覆盖所有菜单项标题与复制成功/失败提示。
- 中文标签简洁直接、无句末句号；需要弹窗确认的危险项或二级交互操作统一带省略号 `…`。

### 4.3 React Hooks 与错误处理

- 所有新增 Hook（`useCallback`、`useEffect`、`useContext`、`useMemo`）必须置于任何提前 `return` 语句之前。
- 剪贴板读取（粘贴）在浏览器预览或受限 WebView 下若触发权限拒绝，通过 `toast.warn` 给出清晰提示而不抛出未捕获异常。
- ReactFlow 画布右键回调中通过 `attachContextMenu(event, ...)` 注入专属条目，与 `ContextMenuProvider` 的冒泡捕获天然衔接，避免出现 ReactFlow 原生事件拦截导致菜单无法弹出的情况。

---

## 5. 验证与验收标准

1. **类型检查与打包**：`cd apps/desktop && npx tsc --noEmit && npm run build` 通过（0 errors）。
2. **核心逻辑单元测试**：验证 `resolveGlobalSections` 的分组排序、空分组折叠、`replaceEditSection` 替换、`suppressFallback` 控制、可编辑元素/选区/链接/代码块识别以及视口边界坐标翻转算法。
3. **浏览器实景核查（`http://localhost:1420`，亮/暗双模式）**：
   - 验证普通空白区、文本选区（含会话页引用到对话）、输入框、链接、代码块菜单正确响应；
   - 验证侧边栏项目行与会话行右键菜单（含复制路径/ID、归档、移除/删除二次确认）；
   - 验证内容浏览器标签页（关闭/关闭其他/关闭右侧/最大化）、文件树（文件/目录/刷新）、终端（复制/粘贴/清屏/新建）与运行态拓扑画布；
   - 验证编排工坊节点、连线、画布空白右键（含内置只读模板禁用态）；
   - 验证视口右下角触发右键自动向左/向上翻转不溢出、键盘方向键 + Esc 导航、`Shift + 右键` 放行原生菜单、控制台无未捕获错误。

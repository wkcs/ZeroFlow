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
- **版本管理与自动发版红线**：
  1. **单一真相源与统一入口**：ZeroFlow 全仓主版本号以根 `Cargo.toml` 的 `[workspace.package].version` 为唯一真相源，受控锁步范围包含 `Cargo.toml`、`Cargo.lock`（本地 workspace 成员包）、`apps/desktop/src-tauri/tauri.conf.json`、`apps/desktop/package.json`、`packages/zeroflow-plugin-sdk/package.json` 及动态扫描的 `plugins/*/zpf.toml`；所有版本同步、校验、`CHANGELOG.md` 写入与打 Tag 必须统一通过 `node scripts/version.mjs` 执行，**严禁手工逐个编辑版本号文件或绕过脚本直接 `git tag`**。`official-plugins/*/zfw.toml` 独立版本化，不得跟随主版本号覆盖。
  2. **面向用户交付自动触发**：每当完成一项面向用户的新功能、Bug 修复、性能优化或可见 UI/行为改动并准备收尾提交时，**必须加载并遵循 [`.agents/skills/version-release/SKILL.md`](.agents/skills/version-release/SKILL.md)**，按「先验证并提交独立业务 commit → `node scripts/version.mjs release` 升版、写入中文 `CHANGELOG.md`、提交 `chore(release): vX.Y.Z` 并打本地 Annotated Tag `vX.Y.Z` → `node scripts/version.mjs check --tag vX.Y.Z --strict-changelog` 复核」完成闭环；纯文档（`docs:`）、纯测试（`test:`）、无用户感知内部重构及开发中 WIP 提交跳过发版。
  3. **安全护栏**：`0.x` 开发阶段未经用户明确指令严禁升级至 `1.0.0`（破坏性变更升 `minor` 并在变更日志标明「破坏性变更」）；严禁自动执行 `git push`，仅在汇报中给出手动推送命令。
- **Windows 子进程拉起红线（杜绝黑色命令行弹窗）**：release 版桌面端是无控制台的 GUI 进程，在 Windows 上用 `Command` 拉起 `git` / `cmd` / 运行时 CLI 等控制台程序时，若不带 `CREATE_NO_WINDOW`，系统会为每个子进程弹出黑色命令行窗口（长驻子进程期间一直停留）；该标志**不会向孙进程传递**，所以每个拉起点都必须单独设置。
  1. 同步拉起（`std::process::Command`）统一通过 `zf_vault::proc::hidden_command(program)` 构造，禁止直接 `Command::new`；
  2. 异步拉起（`tokio::process::Command`）统一在构造后调用 `zf_runtime_kit::proc::configure_isolated_command`，或在 `#[cfg(windows)]` 块内设置 `cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW)`；
  3. 每个拉起点（含 `.output()` / `.spawn()` / `.status()`）都要设置，仅测试代码（`#[cfg(test)]`）可豁免；
  4. 该问题只在 release 安装包下可见（debug 版桌面端自带控制台，子进程会继承），macOS / Linux 开发期无法复现，新增子进程调用后必须按本条自查。

---

## 二、Modern UI 设计方向（Direction）

ZeroFlow 是一款面向工程师的**沉静、精密、有呼吸感的工程工作流调度台**，完整规范见 [design-system.md](file:///Users/nick/.gemini/antigravity/worktrees/ZeroFlow/redesign_zeroflow_layout_style/docs/design/design-system.md)。

- **产品定位**：本地与远端多智能体工作流编排、审批与执行工作台。
- **气质关键词**：沉静、精密、克制、有呼吸感（calm, exact, breathable, unhurried）。
- **世界与材质**：建筑制图桌与精密纸面仪器——柔和浅灰/深炭桌面底座托起纯净无杂线的圆角纸页，依靠 `6%` 极细发丝线、无边框浅灰凹槽与温润石墨墨色建立层次，拒绝粗灰硬框与十字分割线。
- **唯一视觉焦点原则**：界面外壳（侧栏、桌面标题行、工具条、卡片壳）保持绝对安静；色彩与视觉丰富度只留给**真实内容与需要人介入的语义状态**（待审批/异常提醒、运行中节点脉络、工作流拓扑图、工程度量图表、Diff）。

### 严禁出现的 AI Slop 与粗糙布局反模式

- 禁止紫蓝/彩虹渐变背景、渐变文字、发光阴影（colored glow）、霓虹描边、毛玻璃光球（glossy blobs）。
- 禁止在标签、标题、按钮前堆砌装饰性 Emoji（统一使用 `lucide-react` 线性图标）。
- 禁止感叹号文案、迎宾口号（如「欢迎回来！」「立即解锁」）、无意义的 `PRO` / `New` / `Beta` 闪烁徽章。
- 禁止在所有卡片内随意塞入毫无意义的小火花图或装饰性图标。
- **禁止十字分割线与贴边挤压**：禁止在圆角纸页内部顶上画贯穿横线，禁止在纸页内切出带竖线+横线的二次侧轨，禁止内容容器 `padding: 0` 让卡片紧贴边缘或全宽拉扁，禁止把一切列表都硬塞进带粗灰边框的盒子里。

---

## 三、三层 Design Tokens 与主题规范

**唯一真相源**：[tokens.css](file:///Users/nick/.gemini/antigravity/worktrees/ZeroFlow/redesign_zeroflow_layout_style/apps/desktop/src/styles/tokens.css)（含 Primitive / Semantic / Density 三层令牌，以及石墨、靛紫、信号绿、暖砂工坊、北欧石板五套主题与亮/暗双模式）。

- **严禁硬编码**：业务 CSS（`layout.css`、`primitives.css`、`xyflow.css`、`assistants.css`）及 TSX 内联样式中**禁止硬编码**色值（`#hex` / 语义 `rgba(...)`）与阴影（`rgba(15, 23, 42, ...)`），统一引用 CSS 变量（`--zf-bg-*`、`--zf-border-*`、`--zf-text-*`、`--zf-accent*`、`--zf-primary-*`、`--zf-ok/warn/err/info/dynamic*`、`--zf-shadow-*`）。
- **文本三级层级**：仅使用 `--zf-text-primary`（温润深石墨，主标题/正文）、`--zf-text-secondary`（次要信息）、`--zf-text-muted` / `--zf-text-faint`（辅助说明/时间/占位），不要发明散落的中间灰。
- **发丝线降噪与暗色景深**：亮色发丝线控制在 `6%`（`subtle`）/ `10%`（`default`）；暗色模式下依靠表面色阶（`app` < `surface` < `well` / `card` < `elevated`）与发丝线建立景深，普通卡片不加厚重阴影，仅悬浮对话框、弹出菜单、抽屉与 Modal 使用 `--zf-shadow-md` / `--zf-shadow-lg`。
- **柔和主操作按钮与对比度底线**：默认石墨主题主操作按钮使用柔和信号蓝柔底（`--zf-primary-bg` / `--zf-primary-fg`），兼顾克制不喧宾夺主与高辨识度；所有强调与主按钮对比度必须 ≥ `4.5:1`，严禁写死 `color: #ffffff`。
- **语义色极端克制**：琥珀（`warn`）与朱红（`err`）优先留给**待审批与异常中断**，信号蓝（`info`）用于运行中状态；已完成与常规元信息保持低饱和中性灰，避免满屏绿色边框药丸喧宾夺主。

---

## 四、排版与中文（CJK）规范

- **字体栈**：中文优先无衬线（`--zf-font-sans`：`PingFang SC`, `Noto Sans SC`, `Hiragino Sans GB`, `Microsoft YaHei`, `Inter`）搭配等宽数字与代码字体（`--zf-font-mono`：`JetBrains Mono`, `Cascadia Code`, `SFMono-Regular`）。
- **字号阶梯与最小底线**：
  - 使用令牌 `--zf-text-2xs`（`11px`）、`--zf-text-xs`（`12px`）、`--zf-text-sm`（`13px`）、`--zf-text-base`（`14px`）、`--zf-text-md`（`15px`）、`--zf-text-lg`（`18px`）、`--zf-text-xl`（`24px`）。
  - **严格底线**：全站禁止低于 `11px` 的字号（禁止 `10px`、`10.5px`），确保中文笔画密集字符清晰可读。
- **字重与样式**：
  - 仅使用 `400`（正文）、`500`（标签/列表项/按钮）、`600`（标题/大数字/强强调）；禁止 `700`–`900` 粗黑标题。
  - **禁止斜体**（`font-style: italic`）与大字距全大写标签（`text-transform: uppercase`）。
- **排版细节**：
  - `html` 显式声明 `lang="zh-Hans"` / `en`，全局启用 `line-break: strict;`，标题启用 `text-wrap: balance;`。
  - 所有计数器、耗时、指标、版本、表格数字必须添加 `.zf-tabular`（`font-variant-numeric: tabular-nums`），避免实时刷新抖动。
  - 中文与按钮/标签文案简洁直接，不使用句末句号；多句说明段落保留规范中文全角标点。加载态统一使用省略号 `…`（如「加载中…」「保存中…」）。

---

## 五、间距、圆角与桌面端布局规范

- **严格 `4px` 栅格**：所有 `margin`、`padding`、`gap`、固定行高优先取 `4px` 的倍数（控件内部微调允许 `2px`）。
- **桌面密度令牌与居中留白**：
  - 舒适模式（默认）：`--zf-sheet-gap: 8px`，`--zf-sheet-header-h: 44px`，`--zf-card-pad: 16px`，`--zf-sidebar-w: 248px`，`--zf-page-max-w: 1120px`。
  - 紧凑模式（`[data-density="compact"]`）：`--zf-sheet-gap: 6px`，`--zf-sheet-header-h: 40px`，`--zf-card-pad: 12px`。
  - **居中阅读容器**：仪表盘、运行态势、运维与度量、资产中心等信息类页面在圆角纸页内居中限宽（`960px–1120px`）并保持充裕水平呼吸边距（`clamp(24px, 4vw, 44px)`）与纵向区块间距（`16–24px`），严禁 `padding: 0` 贴边拉扁。
- **嵌套圆角法则**：内圆角 = 外圆角 - 间距（最小 `6px`）。居中弹窗 `--zf-radius-modal`（`18px`）> 主工作区圆角纸页 `--zf-radius-sheet`（`14px`）& 业务卡片 `--zf-radius-lg`（`14px`）> 按钮与输入框 `--zf-radius-md`（`10px`）> 侧栏行与轻量选项 `--zf-radius-sm`（`8px`）> 徽标与键帽 `--zf-radius-xs`（`6px`）。
- **Desk + Title Row + Below-Titlebar Sheet 架构（核心原则）**：
  - 全站取消顶部菜单栏与全局横贯顶栏，**左上角不放置应用 Logo 图标与品牌文字**（品牌标识仅出现在「关于」与引导弹窗），红绿灯右侧留 `14px` 呼吸间距后排列无框极简控制图标（折叠侧栏、搜索命令等）。
  - 窗口底座 `--zf-bg-app` 同时承载左侧栏与**顶部 `44px` 标题行**；`<SheetHeader>` 位于底座上、透明无底边线；真正的圆角白纸 `.zf-sheet-paper` 从标题行**正下方**浮起，彻底消除顶部横切线与十字交叉线。
  - **侧边栏收起即全隐藏**：收起态不留 60px 带 Logo 窄轨，左侧仅保留 `8px` 底座留白；左上角控制图标驻留原地，右侧首张 `<SheetHeader>` 左侧自动缩进避让。侧栏导航与会话选中态采用无框柔和柔灰底（`--zf-bg-active`），不画白底边框与阴影。
  - **单 Sheet 页面与反十字线二级导航**：运行态势、决策收件箱、资产中心、运维与度量、扩展视图均包裹在单 `<Sheet>` 内；资产中心与运维与度量取消纸内竖向侧轨，改为纸页顶部的轻量无框分段导航栏。
  - **双 Sheet 并排工作台**：项目会话页（`flow`）、编排工坊（`studio`）与助手页（`assistants`）由两张齐平的独立圆角 `<Sheet>` 构成，各自拥有底座内 `44px` 标题行，中间 `8px` 缝隙由 `<SheetSplitResizer>` 负责拖拽。
  - **独立设置弹窗**：设置通过独立居中圆角弹窗 `SettingsModal`（`18px` 圆角、左侧 `224px` 纵向分类导航 + 搜索过滤、右侧独立滚动区）唤起，不打断背景会话或编排工坊草稿。
- **四级表面材质规范**：
  - **Well（静谧槽 `variant="well"`）**：极淡柔灰底 `--zf-bg-well`，**零外边框**，用于图表与只读统计块；
  - **Tile（发丝砖）**：默认极细 `6%` 内发丝线，三段垂直数字排版（标签 / `24–26px` 主数 / 对比说明），选中态切柔灰实底并去边框，用于 KPI 与指标摘要；
  - **Lifted Card（轻浮白卡）**：纯白底 + `6%` 极细柔边 + 轻柔双层微影（暗色靠表面明度阶梯），用于资产卡、模板卡与快捷表单；
  - **Borderless Row（无框列表行）**：按项目分组、无边框、悬停柔和灰底，用于运行态势流程清单与密集列表。
- **跨平台窗口控制与原生拖拽双保险**：
  - macOS：原生 Overlay 红绿灯集成在窗口左上角 `44px` 底座行，控制图标与其保持 `14px` 间距；侧栏收起时控制图标原地不动，首张 `<SheetHeader>` 左侧安全缩进避让。
  - Windows / Linux：极简三键 `<WindowControls />` 悬置于右上角 `44px` 底座行，最右侧 `<SheetHeader reserveWindowControls>` 自动预留右侧安全宽度。
  - 侧栏顶行与所有 `<SheetHeader>` 统一挂载 `data-tauri-drag-region` 与 `useWindowDragHandlers()` 非交互区单击拖窗 / 双击最大化兜底。

---

## 六、公共组件库与交互组件规范

所有界面必须优先复用 `apps/desktop/src/components/ui/` 中的统一组件，禁止各页面各自造风格：

- **禁止原生 `<select>`**：全部使用基于 Portal 定位的 `<Select>` 组件（解决 macOS WKWebView 下覆盖触发框、位置跳动与外部点击不收起问题）。
- **浮层与菜单**：`<Popover>` / `<DropdownMenu>` / `<Modal>` 统一通过 Portal 渲染并接入 `modalStack` 顶层 `Escape` 栈，层级严格遵循 `--zf-z-dropdown (60) < --zf-z-modal (80) < --zf-z-popover (100) < --zf-z-toast (140)`。
- **工作流画布曲线与端头规范**：全站工作流画布禁止使用生硬的 90° 硬折线与 `MarkerType.ArrowClosed` 实心尖三角箭头；前向无障碍边统一走三次贝塞尔平滑曲线，绕障/回边走 `24px` 大圆弧平滑轨道，端头统一引用顶层常驻 `<FlowEdgeMarkerDefs />` 提供的 `8×8px` 圆角微弧开放 V 尖。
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
   - 核查暗色与亮色双模式下的对比度（尤其柔和信号蓝主按钮、悬浮气泡、选中态与 `6%` 发丝线）。
   - 核查左上角无应用 Logo 图标与文字，无顶部菜单栏，顶部 `44px` 标题行坐落于底座之上，圆角纸页从标题行下方浮起，全站无十字分割线。
   - 核查运行态势、运维与度量、资产中心均具备居中呼吸容器与充裕留白，无卡片贴边挤压、无纸内竖轨十字交叉、无满屏绿色药丸轰炸。
   - 核查独立设置弹窗（左侧纵向分类栏、搜索过滤、二级弹窗层级与 `Esc` 逐层关闭）与侧栏无框柔和选中态。
   - 核查工作流画布连线为平滑曲线与圆角微弧端头，且侧栏选中会话状态点与文字零重叠。
   - 核查控制台无未捕获 JS / React 错误。
   - 核查未引入低于 `11px` 的字号、硬编码色值或 `transition: all`。
   - 核查所有展示运行时与模型的位置均已映射友好名称（未裸露原始 `runtime_id` / `model_id`）。

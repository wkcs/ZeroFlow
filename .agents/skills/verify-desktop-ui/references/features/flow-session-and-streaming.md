# 项目会话与流式对话（Flow Session & Streaming）

## 子功能
- 双 Sheet 并排工作台（`FlowDetailView` / `PlainChatView`）：左侧编排/对话纸页 + 中间 `8px` `<SheetSplitResizer>` + 右侧内容浏览器纸页（拓扑画布、交付件、日志）
- 流式增量输出、乐观用户消息展示、排队消息（queued）与草稿按会话隔离
- 输入框运行时/模型选择、中文输入法（IME）组合态防误发与 `⌘↵` / `Ctrl+Enter` 引导发送
- 多运行时 v3 原生权限选择器（`PermissionModePicker`）：支持 `Shift+Tab` 循环切换当前运行时的原生权限模式（含 `HookEnforced` 守护标记，绝不虚标不支持的 `auto`/`plan`）
- 正交 `Plan` 开关芯片：仅在声明支持正交 Plan 的运行时（如 Codex）下显示，独立于权限模式
- 运行中需重启生效提示与双段式停止：修改需重启选项时在输入栏上方显示单行安静提示；点击停止超 10s 未结束时就地切换为「强制终止」（Force Stop）
- 原生子代理内联折叠组（`SubagentRunGroup`）与窗格内滑出详情抽屉（`SubagentDetailDrawer`）：支持多子代理合并摘要、同级胶囊切换、按能力显示单子代理停止按钮，抽屉滑出时底层主对话保持挂载

## 用户视角入口
- 左侧栏任意项目下点击具体工作流或普通对话会话（`mockBackend` 预置 `20261205-001`「重构主题引擎与工作台 UI」等）
- 在项目标题旁点击「新建会话」发起新会话
- 顶部操作点击「打开右侧内容浏览器」或「切换编排 Agent 会话」
- 在输入栏底部点击权限模式选择器（或焦点在输入区按 `Shift+Tab`）切换权限，在 Codex 下点击 `Plan` 开关；点击时间线内的子代理行打开 `SubagentDetailDrawer`

## 预览驱动与验收重点
- 在两个不同会话间来回切换：确认各自草稿、选中运行时/模型、权限模式、滚动位置与流式状态互不串扰
- 发送一条新消息并观察直到回复稳定：确认乐观用户消息平滑过渡为落盘消息，无短暂消失、无双气泡浮入
- 切换 Claude Code / Codex / Pi 等运行时并测试 `PermissionModePicker` 与 `Shift+Tab`：确认仅呈现该运行时诚实声明的权限模式、正交 `Plan` 仅在支持的运行时出现；在 `1280×800` 开启右侧面板时核查底部工具条（模型、权限、Plan、自动交接、发送按钮）自动折行且零重叠
- 展开并点击 `SubagentRunGroup` 进入 `SubagentDetailDrawer`：确认子代理流与主对话物理隔离、同级胶囊切换顺畅、支持单停的运行时展示停止按钮
- 拖动中间 `<SheetSplitResizer>` 改变双 Sheet 宽度：确认平时静默隐藏、悬停/拖拽出现柔和握把，双纸页顶部标题行始终齐平
- 核查运行时与模型选择器及时间线分割线均经 `runtimeDisplay.ts` 展示友好名称（非裸 `runtime_id` / `model_id`）
- 切换右侧浏览器中的画布/交付件标签并核查滚动隔离（`overscroll-behavior: contain`）与控制台零报错

## 常见坑与假绿陷阱（Gotchas）
- **IME 选词误发送**：中文输入法下按回车选词触发 `compositionend` 后残留的 `keydown(Enter)`，未接 `useImeCompositionGuard` 会直接发出半截拼音
- **快照覆写实时流**：后台刷新列表或切回会话时，旧快照若直接覆写 `flowSessionStore` 会导致刚流出的正文瞬间消失
- **条件 Hooks 崩白屏**：切换空会话与有效会话时若有提前 `return` 后调用 Hook，会在切页瞬间触发 React 白屏

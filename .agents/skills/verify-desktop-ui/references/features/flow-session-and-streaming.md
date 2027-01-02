# 项目会话与流式对话（Flow Session & Streaming）

## 子功能
- 双 Sheet 并排工作台（`FlowDetailView` / `PlainChatView`）：左侧编排/对话纸页 + 中间 `8px` `<SheetSplitResizer>` + 右侧内容浏览器纸页（拓扑画布、交付件、日志）
- 流式增量输出、乐观用户消息展示、排队消息（queued）与草稿按会话隔离
- 输入框运行时/模型选择、中文输入法（IME）组合态防误发与 `⌘↵` / `Ctrl+Enter` 引导发送
- 多运行时 v3 原生权限选择器（`PermissionModePicker`）：支持 `Shift+Tab` 循环切换当前运行时的原生权限模式（含 `HookEnforced` 守护标记，绝不虚标不支持的 `auto`/`plan`）
- 正交 `Plan` 开关芯片：仅在声明支持正交 Plan 的运行时（如 Codex）下显示，独立于权限模式
- 运行中需重启生效提示与双段式停止：修改需重启选项时在输入栏上方显示单行安静提示；点击停止超 10s 未结束时就地切换为「强制终止」（Force Stop）
- 原生子代理内联折叠组（`SubagentRunGroup`）与窗格内滑出详情抽屉（`SubagentDetailDrawer`）：支持多子代理合并摘要、同级胶囊切换、按能力显示单子代理停止按钮，抽屉滑出时底层主对话保持挂载
- 三栏模型与动态选项浮层（`ModelOptionPopover`）：左栏三态认证点（就绪 / 需登录 / 认证待验证），中栏按主干折叠模型变体（如 `[1m]` / 日期快照折叠子行）并右对齐 `.zf-tabular` 上下文窗口，右栏按 10 级升序展示思考档位与能力驱动动态选项（`fast_mode`、`service_tier`、ACP 配置项），支持偏好记忆回显、跨模型向下偏向吸附、`conflicts_with` 互斥解除与 `idle_only` 运行中禁切
- 5 组作用域隔离斜杠命令与排队门控：严格按 `builtin > provider > mcp_prompt / skill > plugin` 去重与执行；PlainChat 隐藏并拦截 `/dispatch`、`/recover`、`/rework`；选中 `insertOnly` 或含 `{{slot}}` 模板占位符命令时插入并自动反选首个槽位；排队中的 `/` 命令禁用「立即插入」Steer 按钮
- 原生上下文占用进度环与压缩浮层（`ContextUsageControl`）：工具栏呈现 `16px` SVG 进度环与 `.zf-tabular` 百分比，Portal 浮层（接入 `modalStack`）展示 token 构成与自动压缩阈值、手动压缩（含 IME 安全自定义指令输入）及自动压缩开关；严格受 `supports_context_usage` / `supports_compact` / `supports_compact_instructions` / `supports_auto_compaction_toggle` 门控，不支持时彻底隐藏并拦截 `/compact`
- 3 级原生回退确认（`RewindConfirmModal`）与暂存横幅（`StagedRewindBanner`）：`rewind === "history-and-files"` 提供「回退历史并恢复文件 / 仅回退对话历史」单选，支持两阶段回退时在输入栏上方展示 `StagedRewindBanner`（取消回退 / 确认提交）；`rewind === "history-only"` 仅说明回退历史且不渲染文件恢复项；`rewind === "none"` 彻底隐藏时间线回退按钮与历史消息编辑重发入口；`/clear` 分隔线前的旧纪元消息同步禁露回退、编辑与分叉入口
- 原生会话分叉（Workflow & PlainChat 双视图）：受 `supports_fork` 与逐轮锚点门控（最新持久化轮次允许从会话末尾直接分叉，`/clear` 旧纪元禁用），支持从指定轮次创建独立原生分叉会话并自动切换
- `/btw` 支线问答独立浮层（`SideQuestionPopover`）：仅当 `side_question !== "none" && hasNativeSession` 时显示入口与 `/btw` 命令，Portal 浮层顶部诚实标注「原生支线」或「临时分叉 · 只读」；主轮次流式运行期间可并发多轮纯文本提问，关闭或切会话即销毁、零污染主时间线；Enter 提交与 `Esc` 关闭均具备 IME 组合态保护
- 原生 Turn Diff 查看器（`TurnDiffSheet`）：仅展示运行时原生上报的 `TurnDiffRecord[]`（绝不伪造 `git diff`），入口与 `/diff` 受 `supports_turn_diff || turnDiffs.length > 0` 门控；Workflow 走右侧内容浏览器 `"diff"` 标签页，PlainChat 走右侧 Portal 滑出抽屉（接入 `modalStack` 与 IME 安全 `Esc`），支持多轮切换与大 Diff 渐进展开
- 持久化队列托盘（`ComposerQueueTray`）与显式 Hold-on-Stop 暂停条：待发送队列按会话持久化（跨刷新保持），支持上移/下移重排与 IME 安全行内编辑（保留原附件）；停止运行中轮次时进入显式 Hold 暂停态并展示「队列已暂停 · 继续发送 / 清空」，暂停期间绝不自动消费；「立即插话（Steer）」受 `steering !== "none"` 且非 `/` 命令门控；支持 `supports_native_followup_queue` 时直通原生跟进队列；支持 `supports_queue_mode`（如 Pi）时通过 `QueueModeMenuButton`（自定义 Portal + `modalStack` 浮层，零原生 `<select>`）切换 `steering_mode` / `followup_mode` 及清空队列
- 超长思考有界滚动与流式节流（`thinkingRender.ts`，主时间线与 `SubagentDetailDrawer` 共用）：展开思考块默认限高 `360px` 有界滚动（`overscroll-behavior: contain`），流式态按 `120ms` 节流并在贴底时自动跟随（用户上滚即不抢滚动条）；流式超 `8,000` 字降级为纯文本尾部有界渲染，静态超 `20,000` 字按段截断并提供「展开完整」切换

## 用户视角入口
- 左侧栏任意项目下点击具体工作流或普通对话会话（`mockBackend` 预置 `20261205-001`「重构主题引擎与工作台 UI」等）
- 在项目标题旁点击「新建会话」发起新会话
- 顶部操作点击「打开右侧内容浏览器」或「切换编排 Agent 会话」
- 在输入栏底部点击模型触发器打开 `ModelOptionPopover`（验证 `[1m]`、速度档、快照展开、思考等级记忆与吸附、`Esc` 逐层关闭）
- 在输入栏键入 `/` 触发 5 组菜单（含 `mcp__github__review_pr {{pr_number}}`、`supports_compact` 门控的 `/compact`、`side_question` 门控的 `/btw`、以及 `supports_turn_diff || turnDiffs.length > 0` 门控的 `/diff`）
- 在输入栏底部点击权限模式选择器（或焦点在输入区按 `Shift+Tab`）切换权限，在 Codex 下点击 `Plan` 开关；点击时间线内的子代理行打开 `SubagentDetailDrawer`
- 在支持上下文上报的运行时下点击输入栏 `ContextUsageControl` 进度环查看 token 构成、发起压缩或切换自动压缩；点击时间线消息操作区的「回退」/「编辑重发」/「分叉」入口，或在有原生会话且支持支线问答时点击 `/btw` 按钮打开 `SideQuestionPopover`
- 在 Workflow 右侧内容浏览器切换到 `"diff"` 标签页，或在 PlainChat 点击工具栏 Diff 按钮 / 输入 `/diff` 打开 `TurnDiffSheet` 抽屉；在忙碌态排队多条消息并在 `ComposerQueueTray` 测试重排、行内编辑、停止后 Hold 暂停条及 Pi `QueueModeMenuButton`

## 预览驱动与验收重点
- 在两个不同会话间来回切换：确认各自草稿、选中运行时/模型、权限模式、持久化队列、滚动位置与流式状态互不串扰
- 发送一条新消息并观察直到回复稳定：确认乐观用户消息平滑过渡为落盘消息，无短暂消失、无双气泡浮入；核查预览态发消息后 `zeroflow://commands-updated` 实时补入 `mcp__jira__summarize_issue`
- 打开 `ModelOptionPopover` 核查：Claude Sonnet 4.6 折叠为单主行且右侧显示 `.zf-tabular` `200K`/`1M`、日期快照默认折叠可展开、切换 `fast_mode` / `service_tier` / `[1m]` 即时落盘、切回已配置模型回显记忆思考等级、跨模型未记忆时按 10 级谱系最近档向下吸附；OpenCode 左栏显示中性「认证待验证」与悬停 `opencode auth login`；`Esc` 严格逐层关闭（Nested `<Select>` → 浮层 → 外层弹窗）
- 在 PlainChat 与 Workflow 会话分别键入 `/`：确认 PlainChat 隐藏 `/dispatch` / `/recover` / `/rework` 且手敲 `/dispatch` 被拦截；选中 `mcp__github__review_pr` 后自动插入并反选 `{{pr_number}}`；忙碌态排队 `/` 命令禁用「立即插入」Steer 按钮且悬停显示提示
- 切换 Claude Code / Codex / Pi 等运行时并测试 `PermissionModePicker` 与 `Shift+Tab`：确认仅呈现该运行时诚实声明的权限模式、正交 `Plan` 仅在支持的运行时出现；在 `1280×800` 开启右侧面板时核查底部工具条（模型、权限、Plan、上下文环、队列模式、自动交接、发送按钮）自动折行且零重叠
- 核查 `ContextUsageControl` 门控与浮层：支持 `supports_context_usage` 且存在真实 `context_window > 0` 时展示进度环与浮层，按 `supports_compact` / `supports_compact_instructions` / `supports_auto_compaction_toggle` 诚实显隐压缩操作与自动压缩开关；不支持压缩的运行时隐藏入口并拦截手敲 `/compact`
- 核查 3 级回退、`/clear` 纪元边界与全量分叉：`history-and-files` 弹窗展示双单选并在两阶段暂存时显示 `StagedRewindBanner`；`history-only` 绝不渲染文件恢复选项；`rewind=none` 时时间线彻底无回退按钮与历史消息编辑重发入口；`/clear` 之前旧纪元消息不展示回退/编辑/分叉；Workflow 与 PlainChat 均按 `supports_fork` 与锚点门控展示分叉入口
- 核查 `/btw` `SideQuestionPopover`：仅在 `side_question !== "none" && hasNativeSession` 时可用，主轮次运行中仍可并发提问并验证主时间线零新增消息；中文输入法组合态按 `Esc` 仅退出组字而不误关浮层，关闭浮层或切会话后支线对话清空
- 核查 `TurnDiffSheet`：仅在 `supports_turn_diff || turnDiffs.length > 0` 时展示入口与 `/diff`，Workflow `"diff"` 标签页与 PlainChat 滑出抽屉均按真实轮次记录展示文件变更且支持多轮切换；不支持且无历史记录时不渲染伪造 Diff
- 核查 `ComposerQueueTray` 与 Hold-on-Stop：忙碌态加入多条消息后刷新页面确认队列保持，验证上移/下移重排、IME 安全行内编辑保留原附件、点击停止后进入显式 Hold 暂停条且不自动续发；切至支持 `supports_queue_mode` 的 Pi 运行时验证 `QueueModeMenuButton` 浮层切换投放模式及原生 follow-up 直通
- 核查超长思考块渲染：流式与静态超长思考在 `360px` 内有界滚动且贴底自动跟随，手动上滚后停止自动拉底；流式超 `8,000` 字平滑降级为纯文本尾部渲染，结束后超 `20,000` 字可点「展开完整」切换完整内容
- 展开并点击 `SubagentRunGroup` 进入 `SubagentDetailDrawer`：确认子代理流与主对话物理隔离、同级胶囊切换顺畅、支持单停的运行时展示停止按钮
- 拖动中间 `<SheetSplitResizer>` 改变双 Sheet 宽度：确认平时静默隐藏、悬停/拖拽出现柔和握把，双纸页顶部标题行始终齐平
- 核查运行时与模型选择器及时间线分割线均经 `runtimeDisplay.ts` 展示友好名称（非裸 `runtime_id` / `model_id`）
- 切换右侧浏览器中的画布/交付件/Diff 标签并核查滚动隔离（`overscroll-behavior: contain`）与控制台零报错

## 常见坑与假绿陷阱（Gotchas）
- **IME 选词误发送与误关浮层**：中文输入法下按回车选词或按 `Esc` 取消组字会触发残留键盘事件，输入框、压缩指令、队列行内编辑与 `SideQuestionPopover` / `TurnDiffSheet` 均须走 `useImeCompositionGuard` / `isNativeImeKeyEvent`
- **快照覆写实时流**：后台刷新列表或切回会话时，旧快照若直接覆写 `flowSessionStore` 会导致刚流出的正文瞬间消失
- **能力伪造与旧纪元越界**：`rewind=none` 时必须同时隐藏回退按钮与历史消息编辑重发入口；`/clear` 分隔线前的旧纪元消息严禁暴露分叉/回退/编辑；`TurnDiffSheet` 严禁在后端无记录时自行执行 `git diff` 伪造变更
- **Hold 暂停态误自动消费**：停止运行中轮次后若未保持显式 `queueHeld`，队列中的下一条消息会在停止瞬间自动发出破坏用户预期
- **条件 Hooks 崩白屏**：切换空会话与有效会话时若有提前 `return` 后调用 Hook，会在切页瞬间触发 React 白屏

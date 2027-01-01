# 决策收件箱与 Gerrit 产物评审（Approvals & Gerrit Review）

## 子功能
- 决策收件箱主从双栏工作区（`ApprovalCenterView`）：统一聚合待审队列
- 四类阻塞人机交互：极简提问（`AskQuestionPanel`）、权限审批（`permission`）、动态计划门禁（`plan_gate`）、产物版本评审（`GerritArtifactReviewer`）
- 会话内实时审批停靠条（`InlineApprovalDock`）：支持高危破坏性操作警示、自动隐藏「本会话始终允许」（`allow_session_grant = false`）、带 IME 防护的拒绝反馈输入框、子代理来源跳转（「查看子代理」直达 `SubagentDetailDrawer`）与 Plan Markdown 内联预览
- Markdown 渲染、`highlight.js` 全站代码高亮、版本 Diff 对比与原文行级内联批注线程

## 用户视角入口
- 左侧栏点击「收件箱」或快捷键 `⌘2` / `Ctrl+2`
- 或在运行中会话页顶部点击待审批提醒胶囊直达对应审批项，或直接在会话输入栏上方操作 `InlineApprovalDock`

## 预览驱动与验收重点
- 在 `mockBackend` 预置的多种待审条目间切换（如 `apr-ask-106` 提问、`apr-perm-102` 权限、`apr-plan-103` 计划门禁、`apr-review-105`/`104` 产物评审）
- 核查 `InlineApprovalDock` 高危权限卡：确认高危标签使用克制语义色提示、「本会话始终允许」自动隐藏、点击拒绝可展开反馈输入框（中文输入法选词不误提交）、子代理来源卡可直达对应子代理抽屉
- 在 `AskQuestionPanel` 中选择推荐项与自定义回答提交：确认按钮立即进入禁用防重、提交后队列与未读计数同步更新
- 在 `GerritArtifactReviewer` 中切换版本 Diff、点选原文行添加内联批注、测试「批准 / 退回修改」与「取消」：确认退路按钮保持安静中性无破坏色，代码高亮在亮暗双模式下均清晰可读
- 核查主从列表边界清晰、审批确认面视觉层次稳定、不出现满屏刺眼红绿边框

## 常见坑与假绿陷阱（Gotchas）
- **自动弹窗误敲回车批准**：审批/权限卡片弹出时若默认把确认按钮聚焦且无防护，用户打字按回车可能误批准危险操作
- **亮暗模式代码高亮失真**：`highlight.js` 主题变量若残留硬编码浅色或深色背景，切模式后代码区会出现白块或黑底黑字
- **过期审核未标 `stale`**：交付件更新后旧版本审核记录必须明确标示失效状态，不得伪装为最新版本已批准

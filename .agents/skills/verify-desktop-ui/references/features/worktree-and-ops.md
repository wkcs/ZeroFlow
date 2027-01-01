# Worktree 生命周期与运维度量（Worktree & Ops Metrics）

## 子功能
- Worktree 隔离管理：新建会话时的 Worktree 启动选择器（`WorktreeLaunchPicker`）、侧栏分支与状态微标（`WorktreeSessionBadge`）、安全移除弹窗（`RemoveWorktreeDialog`）与总池视图
- 运维与度量（`OpsConsoleView`）：顶部无框轻量分段导航（取消纸内 `.zf-view-rail` 竖轨）、工程度量与双源 Token/费用用量图表、运行健康检查

## 用户视角入口
- 左侧栏点击「运维与度量」或快捷键 `⌘3` / `Ctrl+3`
- 侧栏项目行点击新建会话唤起 `WorktreeLaunchPicker`；已有 Worktree 会话旁点击微标或右键管理
- 设置弹窗内点击「Worktree」或「用量统计」分类查看全局配置与本机日志源开关

## 预览驱动与验收重点
- 进入「运维与度量」切换顶部分段导航标签：确认纸页内**无左轨十字分割线**，内容容器居中限宽（`1120px`）且左右留白舒适
- 检查用量图表与 KPI 砖：确认 Well 浅灰无边框凹槽承载主图、Tile 发丝砖严格三段垂直排版（标签 / `tabular-nums` 主数 / 对比基准）、无彩虹柱与统计卡装饰火花图
- 切换亮色与暗色模式验证图表语义令牌对比度与可读性
- 打开 `WorktreeLaunchPicker` 与 `RemoveWorktreeDialog`：确认普通非 Git 目录优雅降级不报错、移除确认弹窗正文 ≤ 2 句直指后果、取消按钮保持安静中性

## 常见坑与假绿陷阱（Gotchas）
- **假定所有项目都是 Git 仓库**：普通目录工作区下若强行展示分支/Worktree 控件或抛异常，会直接破坏非 Git 用户体验
- **宽屏拉扁与双等大雷同图**：图表区缺少 `max-width` 会在超宽屏被拉成细长条；同屏图表应一主多辅有清晰视觉层级
- **删除弹窗文案话痨**：容易在 `RemoveWorktreeDialog` 塞入三段警告小作文，需严格控制在 1–2 句直述不可逆对象

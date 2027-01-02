# ZeroFlow 桌面端行为级验收地图（Feature Map）

本目录按用户可见功能域索引 ZeroFlow 桌面端核心行为，供 `.agents/skills/verify-desktop-ui/SKILL.md` 在浏览器高仿真预览（`http://localhost:1420`）或真实桌面端执行实景验收时按需加载。

## 使用规则

1. **按改动加载**：改哪个功能只读对应的 1–2 份小文件，不整目录通读浪费上下文。
2. **大回归扫描顺序**：跨模块或外壳级改动时，按下方索引从上到下逐项抽查。
3. **同步维护**：新增入口、快捷键、弹窗或改变用户路径时，在同一笔提交内更新对应文件，保持与源码一致。
4. **固定结构**：每份文件统一包含四节：`子功能`、`用户视角入口`、`预览驱动与验收重点`、`常见坑与假绿陷阱（Gotchas）`。

## 功能域索引（按大回归顺序）

| 顺序 | 功能域文件 | 覆盖范围 |
| --- | --- | --- |
| 1 | [control-tower-and-shell.md](control-tower-and-shell.md) | 窗口外壳（Desk + Below-Titlebar Sheet）、全局侧栏、命令面板、运行态势总览 |
| 2 | [flow-session-and-streaming.md](flow-session-and-streaming.md) | 项目会话双 Sheet 工作台、流式对话、多运行时 v3 原生控件（上下文压缩、回退/分叉、`/btw`、Turn Diff）、持久化队列与右侧内容浏览器 |
| 3 | [workflow-studio-canvas.md](workflow-studio-canvas.md) | 编排工坊递归画布、平滑连线与端头、撤销/重做/导出、悬浮 Copilot 气泡 |
| 4 | [approvals-and-gerrit.md](approvals-and-gerrit.md) | 决策收件箱、极简提问卡片、权限/PlanGate 审批、Gerrit 原文内联批注 |
| 5 | [worktree-and-ops.md](worktree-and-ops.md) | Worktree 新建选择器/侧栏微标/移除弹窗、运维与度量图表、用量统计 |
| 6 | [settings-and-assets.md](settings-and-assets.md) | 独立设置弹窗 8 分区与搜索、Esc 栈、资产中心、亮暗双模式与中英双语切换 |

# 独立设置弹窗与资产中心（Settings Modal & Assets）

## 子功能
- 独立居中圆角设置弹窗（`SettingsModal`，`18px` 圆角）：左侧 `224px` 纵向分类导航 + 搜索过滤 + 右侧独立滚动区，覆盖 8 大分区（`appearance`、`usage`、`worktree`、`runtimes`、`prompts`、`channels`、`notifications`、`extensions`）
- 资产中心（`MarketView` / `AssetPackagesView` / `PluginsView` / `AgentsView` / `SkillsView` / `McpView` / `TemplatesView`）：纸页顶部轻量无框分段导航，覆盖工作流包、插件、Agent、Skill、MCP 与模板
- 五套主题 × 亮暗双模式 × 舒适/紧凑密度 × 中英双语（`zh-Hans` / `en`）即时切换
- 运行时配置页（`RuntimesView`）三态认证展示：区分「就绪 / Ready」、「需登录 / Login required」与中性「认证待验证 / Auth unverified」（`auth_state === "unknown"` 绝不亮红灯误报），并在悬停与详情元数据行透出 `login_hint`（如 `opencode auth login`）；模型上下文窗口统一显示 `200K` / `400K` / `1M`

## 用户视角入口
- 打开设置：侧栏底部齿轮按钮或快捷键 `⌘,` / `Ctrl+,`
- 打开资产中心：左侧栏「资产中心」或快捷键 `⌘5` / `Ctrl+5`

## 预览驱动与验收重点
- 打开设置弹窗并依次测试：
  1. 在「搜索设置分类」输入关键词过滤并清空，确认空结果态与恢复正常；
  2. 在 `appearance` 切换亮/暗模式、切换 5 套主题、切换 `zh-Hans` 与 `en`，核查背景下的工作区与弹窗本身同步生效且英文无溢出；
  3. 唤起设置内的二级确认弹窗（或下拉 `<Select>`）后连续按 `Esc`：确认 `modalStack` 严格按后进先出逐层关闭，不会一次关穿底层设置弹窗；
  4. 切换至 `runtimes` 分区核查 OpenCode 显示柔和中性「认证待验证」标识与 `opencode auth login` 提示（无红灯报错），Claude Code 展示 `200K`/`1M`、Codex 展示 `400K`；
  5. 核查设置页开关/表单遵循反话痨文案预算（无多余原理科普与顶部蓝色提示大框）。
- 进入「资产中心」切换顶部分段导航：确认无纸内 `.zf-view-rail` 竖轨、卡片画廊网格等高对齐、插件安全模式与核心 3 插件禁卸载提示准确、无原生 `<select>`

## 常见坑与假绿陷阱（Gotchas）
- **Portal z-index 错位**：设置弹窗内打开 `<Select>` 或 `<Popover>` 时若层级低于 `--zf-z-modal (80)`，下拉菜单会被遮在弹窗后面点不到
- **Esc 击穿**：未接入 `modalStack` 的子浮层按 `Esc` 会把整个 `SettingsModal` 连带关闭并丢弃未保存表单
- **长英文撑爆分段条与按钮**：只在中文下验收常遗漏英文（如 `Settings` / `Workspaces` / `Approvals`）在窄窗口下的换行截断

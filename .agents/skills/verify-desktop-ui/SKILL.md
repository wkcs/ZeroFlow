---
name: verify-desktop-ui
description: Use when completing, reviewing, or polishing any ZeroFlow desktop UI, CSS style, theme, layout, canvas, modal, i18n copy, or interaction change in apps/desktop before reporting done (桌面端 UI 验收、去 AI 味、unslop、浏览器预览、亮暗模式与文案审查).
---

# ZeroFlow 桌面端 UI 实景验收与去 AI 味（`verify-desktop-ui`）

## 核心原则

编译通过不等于界面合格。凡改动桌面端视觉、文案、布局或交互，必须经过**静态编译与护栏检查 + `http://localhost:1420` 高仿真实景走查 + 九步去 AI 味（unslop）红线审查**，亲眼确认渲染结果与控制台零报错后再交付。

详细视觉令牌与文案预算定义见 [`docs/design/design-system.md`](../../../docs/design/design-system.md)，本技能专注可执行验收流程。

---

## 一、安全启动或复用预览环境

1. **隔离数据红线**：浏览器预览默认走 `apps/desktop/src/preview/mockBackend.ts` 与 `mockBotBackend.ts`，**绝不触碰用户真实 `$ZF_HOME`**。
2. **新 Worktree 依赖检查**：首次在新 worktree 运行前，若缺少 `apps/desktop/node_modules`，先执行：
   ```bash
   cd apps/desktop && yarn install --frozen-lockfile
   ```
3. **复用或启动开发服务**：若 `http://localhost:1420` 已有本 worktree 的健康 Vite 实例，直接复用；否则启动 `cd apps/desktop && npm run dev` 并**记录自己启动的 PID / 任务句柄**。
4. **收尾清理纪律**：结束验收时仅停止本轮自己启动的服务进程，**严禁 `pkill vite` / `killall` 误杀用户或其他会话的进程**。

---

## 二、九步去 AI 味（unslop）Redline 审查顺序

按顺序逐层审视改动页面，发现任一违规当场修复后再重新查看：

| 顺序 | 审查层 | 关键验收标准 |
| --- | --- | --- |
| 1 | **间距** | 严格 `4px` 栅格（微调 `2px`）；同类行等高同距、组内距 < 组间距；同列图标/标签/数字垂直对齐；居中内容容器保持呼吸留白，严禁 `padding: 0` 贴边拉扁 |
| 2 | **色彩** | 零硬编码 `#hex`/语义 `rgba`；外壳彻底安静，色彩聚焦于 1–2 个真实内容焦点；Token 专一不借色；亮色发丝线 `6%`/`10%`；主按钮柔和信号蓝且全主题对比度 ≥ `4.5:1` |
| 3 | **图标** | 零 Emoji 充当图标/标签/数字装饰；无 `✨` 闪星表征 AI；统一 `lucide-react`（`13–16px`、`strokeWidth={1.5}`），颜色继承文字语义角色 |
| 4 | **文案（反话痨）** | 标题行仅 `2–6` 字不塞副标题；分组无无意义眉标与科普说明；开关/字段默认零解释，确需说明 ≤ 24 字单行直说后果；弹窗 ≤ 2 句；空状态 ≤ 16 字 + 1 按钮；占位符 `2–6` 字；已有文字按钮不复读 Tooltip；零感叹号/迎宾语/吹捧词；pending 用进行时，结果动词留给真实结果 |
| 5 | **排版（CJK）** | 全站无 `< 11px` 字号；字重仅 `400`/`500`/`600`；禁斜体与全大写大字距；小字 `letter-spacing: 0`；数字统一 `.zf-tabular` 与同屏精度一致；短文案无句号、多句用全角标点 |
| 6 | **布局与架构** | 左上角无 Logo 与品牌文字；无顶部横切线与纸内 `.zf-view-rail` 十字线；圆角纸页从 `44px` 底座标题行下方浮起；侧栏收起即全隐藏且选中态无硬框；折叠箭头统一居左 |
| 7 | **细节与组件** | 嵌套圆角递减（最小 `6px`）；统计砖禁塞装饰火花图/迷你柱图；图表主次分明且禁彩虹柱；无原生 `<select>`；画布平滑曲线 + 开放 V 尖；安静退路（取消/关闭不用破坏色与键帽）；网格卡片等高截断 |
| 8 | **实景数据与名称** | 预览数据真实合理（无 `[X]` / `123,456`）；所有运行时/模型名经 `runtimeDisplay.ts` 映射友好名；空状态/错误态/加载态完整 |
| 9 | **动效与交互** | 禁 `transition: all`、`animate-pulse`（非实时）、`hover:scale` 与布局属性动画；Enter 提交接入 `useImeCompositionGuard`；快捷键走 `platform/shortcuts.ts`；弹窗走 `modalStack` 支持 `Esc` 逐层关闭；支持 `prefers-reduced-motion` |

---

## 三、四维实景走查矩阵与收口命令

在浏览器打开 `http://localhost:1420`，对改动触及的视图逐一验证：

- **双模式**：亮色与暗色模式下检查对比度、发丝线、选中态与浮层层级；
- **双语**：切换 `zh-Hans` 与 `en`，核查无漏翻译键、无英文溢出撑破按钮或网格；
- **双视口与数据量**：测试常规宽屏与较窄窗口，核查空数据态与多条目列表态均不重叠不崩坏；
- **运行时健康**：检查浏览器控制台零未捕获 JS / React 错误与 Hooks 警告；完成「去模板化检验」（换掉产品名后仍一眼可辨为 ZeroFlow 的 Desk & Sheet 精密工作台）。

最后执行机械门禁并核对退出码为 `0`：

```bash
node scripts/guardrails.mjs --changed
cd apps/desktop && npx tsc --noEmit && npm run build
```

若涉及前端逻辑状态改动，同时运行定向或全部 `cd apps/desktop && bun test`。

---

## 四、常见借口反制

| 常见借口 | 事实与硬性要求 |
| --- | --- |
| “`tsc` 和 `vite build` 过了，样式小改不用看浏览器” | 编译无法发现亮暗对比度失效、十字分割线、侧栏遮挡、文案溢出或控制台运行时报错；**必须实景核查**。 |
| “多写两句开关说明和顶部提示卡片，新手更清楚” | 违反 ZeroFlow 反话痨文案预算，立刻产生浓重 AI 味；把控件命名和默认行为做清楚，删除冗余解释文字。 |
| “只看了亮色中文，暗色和英文应该一样” | 暗色模式表面阶梯与英文长单词溢出是最常复发的缺陷；必须切暗色与英文实查。 |
| “预览页用 `mockBackend` 太麻烦，直接略过” | 若新增接口未补 `mockBackend`，预览立刻报错且阻断后续验收；同步补真实合理样例数据。 |

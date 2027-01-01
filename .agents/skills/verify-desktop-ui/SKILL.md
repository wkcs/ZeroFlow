---
name: verify-desktop-ui
description: Use when completing, reviewing, or polishing any ZeroFlow desktop UI, CSS style, theme, layout, canvas, modal, i18n copy, or interaction change in apps/desktop before reporting done (桌面端 UI 验收、去 AI 味、浏览器预览、Feature Map、实证门槛与文案审查).
---

# ZeroFlow 桌面端 UI 实景验收与去 AI 味（`verify-desktop-ui`）

## 核心原则

编译通过不等于界面合格，“看，页面打开了”也不是验证。凡改动桌面端视觉、文案、布局或交互，必须达到 **实证门槛（Proof Bar）**：通过静态编译与护栏 + 按功能域查阅行为级 Feature Map + 在 `http://localhost:1420` 走真实用户路径并完成九步去 AI 味审查。

完整视觉令牌与文案预算定义见 [`docs/design/design-system.md`](../../../docs/design/design-system.md)；各核心页面行为地图见 [`references/features/README.md`](references/features/README.md)。

---

## 一、安全启动或复用预览环境

1. **隔离数据红线**：浏览器预览默认走 `apps/desktop/src/preview/mockBackend.ts` 与 `mockBotBackend.ts`，**绝不触碰用户真实 `$ZF_HOME`**。
2. **新 Worktree 依赖检查**：若缺少 `apps/desktop/node_modules`，先执行 `cd apps/desktop && yarn install --frozen-lockfile`。
3. **复用或启动开发服务**：若 `http://localhost:1420` 已有本 worktree 的健康 Vite 实例，直接复用；否则启动 `cd apps/desktop && npm run dev` 并**记录自己启动的 PID / 任务句柄**。
4. **清理不删证据**：结束验收时仅停止本轮自己启动的服务进程，**严禁 `pkill` / `killall`**；清理临时进程时绝不删除已留存的验证截图或日志证据。

---

## 二、实证门槛（Proof Bar）与 Feature Map 驱动

1. **先读对应 Feature Map**：验收前打开 [`references/features/README.md`](references/features/README.md)，只读取本次改动触及的功能域小文件（全量回归时按 `README.md` 顺序扫描）。
2. **走真实用户路径**：通过真实点击、已注册快捷键（`platform/shortcuts.ts`）和菜单驱动页面；禁止用控制台直接调内部 setter 充当验收。
3. **证明触发与终态 + 副作用**：核实触发动作到稳定终态的完整变化（含成功 / 取消 / 错误 / 空态 / 切页往返持久化），同时检查 DOM 状态与浏览器控制台零报错；流式或动画态等待可观测终态，不靠盲目 `sleep`。
4. **同步维护 Feature Map**：本次改动若新增页面入口、快捷键或改变用户可达路径，在同一笔改动中同步更新 `references/features/` 对应文件。

---

## 三、九步去 AI 味审查顺序

按顺序逐层审视改动页面，发现违规当场修复后复看：

| 顺序 | 审查层 | 关键验收标准 |
| --- | --- | --- |
| 1 | **间距** | `4px` 栅格（微调 `2px`）；同类行等高同距、组内距 < 组间距；同列图标/标签/数字对齐；居中内容容器留足呼吸边距，严禁 `padding: 0` 贴边拉扁 |
| 2 | **色彩** | 外壳彻底安静，色彩聚焦 1–2 个真实内容焦点；Token 专一不借色；亮色发丝线 `6%`/`10%`；主按钮柔和信号蓝且全主题亮暗对比度 ≥ `4.5:1` |
| 3 | **图标** | 无 Emoji 装饰与 `✨` 闪星表征 AI；统一 `lucide-react`（`13–16px`、`strokeWidth={1.5}`），颜色继承文字语义角色 |
| 4 | **文案（反话痨）** | 标题行仅 `2–6` 字不塞副标题；分组无无意义眉标与科普说明；开关/字段默认零解释，确需说明 ≤ 24 字单行直写后果；弹窗 ≤ 2 句；空状态 ≤ 16 字 + 1 按钮；占位符 `2–6` 字；已有文字按钮不复读 Tooltip；无迎宾/吹捧词；pending 用进行时，结果动词留给真实结果 |
| 5 | **排版（CJK）** | 字重仅 `400`/`500`/`600`；禁斜体与全大写大字距；小字 `letter-spacing: 0`；数字统一 `.zf-tabular` 与同屏精度一致；短文案无句号、多句用全角标点 |
| 6 | **布局与架构** | 左上角无 Logo 与品牌文字；无顶部横切线与纸内 `.zf-view-rail` 十字线；圆角纸页从 `44px` 底座标题行下方浮起；侧栏收起即全隐藏且选中态无硬框；折叠箭头统一居左 |
| 7 | **细节与组件** | 嵌套圆角递减（最小 `6px`）；常规概览砖保持纯数字（用量分析页数据微柱、效率环与 `--zf-chart-series-1..8` 低饱和多系列色板按规范保留）；图表主次分明且禁霓虹发光柱；画布平滑曲线 + 开放 V 尖；安静退路（取消/关闭不用破坏色与键帽）；网格卡片等高截断 |
| 8 | **实景数据与名称** | 预览数据真实合理（无 `[X]` / `123,456`）；运行时/模型名经 `runtimeDisplay.ts` 映射友好名；Loading / Empty / Error 全状态完整 |
| 9 | **动效与交互** | 禁非实时 `animate-pulse`、`hover:scale` 与布局属性动画；Enter 提交接入 `useImeCompositionGuard`；快捷键走 `platform/shortcuts.ts`；弹窗走 `modalStack` 支持 `Esc` 逐层关闭；支持 `prefers-reduced-motion` |

---

## 四、四维实景矩阵与收口命令

在 `http://localhost:1420` 对改动触及的视图逐项实查：
- **双模式**：亮色与暗色对比度、发丝线、选中态与浮层层级；
- **双语**：切换 `zh-Hans` 与 `en`，无漏键、无英文撑破按钮或网格；
- **双视口与数据量**：宽屏与窄屏、空数据与多数据态均不重叠不崩坏；
- **运行时健康**：控制台零未捕获 JS / React 错误与 Hooks 警告，通过「去模板化检验」。

收口执行机械门禁并核对退出码为 `0`：

```bash
node scripts/guardrails.mjs --changed
cd apps/desktop && npx tsc --noEmit && npm run build
```

涉及前端状态逻辑时同步运行 `cd apps/desktop && bun test`。

---

## 五、常见借口反制

| 常见借口 | 事实与硬性要求 |
| --- | --- |
| “`tsc` 和 `vite build` 过了，或者首页截了张图能打开就行” | 编译与“仅能打开”无法证明真实交互路径、副作用与亮暗对比度；必须按 Feature Map 走完真实操作并确认终态与控制台零报错。 |
| “多写两句开关说明和顶部提示卡片，新手更清楚” | 违反 ZeroFlow 反话痨文案预算，立刻产生浓重 AI 味；把控件命名和默认行为做清楚，删除冗余解释文字。 |
| “只看了亮色中文，暗色和英文应该一样” | 暗色表面阶梯与英文长词溢出是最常复发缺陷；必须切暗色与英文实查。 |
| “新增交互没改 Feature Map，之后再补” | Feature Map 滞后会误导下次验收；UI 入口变更必须同步更新对应小文件。 |

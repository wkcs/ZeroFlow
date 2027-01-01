# AGENTS.md — ZeroFlow 仓库工程约束与设计总纲

本文件是 ZeroFlow 仓库的唯一顶层工程规则书（`CLAUDE.md` 直接引用本文件）。保持高信噪比：本文件只写全局红线、核心品味、UI 摘要与命令入口；深度细则按需查阅 `docs/design/design-system.md`、`docs/engineering/` 与 `.agents/skills/`。

> **资产边界声明**：`.agents/skills/` 是供**开发 ZeroFlow 仓库本身**的编程 Agent 使用的技能；`builtins/skills/`、`builtins/agents/` 与 `official-plugins/` 是 ZeroFlow **产品运行时**注入给用户工作流智能体的内置资产，二者职责完全独立，严禁混淆。

---

## 一、ZeroFlow 核心设计理念（最高优先级）

> **以动态工作流为核心：确定性归引擎，语义归模型，边界靠物理锁，能力皆可插拔。**
> 设计理念永远排在第一位；凡违背本节任一条的局部捷径，一律禁止。

1. **Core 领域无关，给原语不写死角色**：内核不含研发专属假设，Bot 只给正交能力原语，不预定义角色枚举。
2. **确定性归引擎，语义归模型**：流转、调度、隔离、快照与客观校验归 Rust 引擎，LLM 只做语义决策与人机沟通。
3. **边界靠物理锁，不靠 Prompt 祈祷**：权限、只读隔离与原生交互收口靠 Harness 与 Hook 硬拦，不靠长提示词口头约束。
4. **交付件贯通全链路，宿主金库为唯一真相**：真相存于 `$ZF_HOME/vaults/`，`.zeroflow/` 仅作只读镜像；先黑匣子与可评测，再谈可回滚的 RSI 进化。
5. **CLI 优先、零端口面、无头常驻**：主干走 `zf` CLI（强 UI 阻塞交互限 3 工具 MCP）；`zf daemon` 单例常驻且零 TCP/UDP 监听；Bot 位于工作流之上并 100% 复用 BYOS Runtime。
6. **开放插拔，沉静克制**：仅静联 3 个核心插件，其余经 ZPF v2 与 `.zfw` 动态扩展；界面外壳彻底安静，把注意力还给工作流与决策本身。

### 技术栈与工程品味

- **技术底座**：Rust Workspace（`zf-contracts`、`zf-runtime-kit`、`zf-store`、`zf-vault`、`zf-host`、`zf-cli`、`zf-engine`、`zf-market`、`zf-orchestrator`、`zf-bot`、`zf-usage`、`zf-workbench`）+ ZeroPluginFW v2（ZPF）+ Tauri v2 + React 19 + TypeScript + Vite（桌面端位于 `apps/desktop/`）；历史决策详见 [`docs/adr/README.md`](docs/adr/README.md)（ADR-001~012）。
- **工程品味准则**：
  - **先修根因再加 UI**：优先更好默认值、自动检测或消除混乱状态，不为罕见边界劣化日常视图或堆砌开关与警告。
  - **边界一次校验**：在 Tauri IPC、远端 RPC、CLI、文件反序列化入口做严格校验，内部传递强类型，避免内层层层重复防御。
  - **不过早抽象**：单次使用的逻辑直接内联，仅在真实复用、清晰边界或显著提升可读性时提取抽象。
  - **保护核心热路径**：启动、切换会话、发送消息、流式渲染路径不引入无必要的同步阻塞或全量重算。
  - **不隐瞒代价**：汇报改动时用直白中文说明验证范围、引入的折中、变慢或未测试路径。

---

## 二、不可谈判的工程红线

1. **全中文规范**：对话交流、文档说明、新增/修改代码注释与 `CHANGELOG.md` 统一使用中文。
2. **保护生产数据与运行中实例**：严禁直接拿用户真实 `$ZF_HOME` 做破坏性调试或写入测试数据；开发与预览使用隔离数据目录或高仿真 Mock。严禁按进程名 `pkill` / `killall` 误杀用户正在运行的 ZeroFlow 或 `zf daemon`，仅停止本轮自己启动并记录 PID 的子进程。
3. **Git 与版本发版红线**：
   - 未经用户明确要求，严禁自动执行 `git push`；提交前核查 `git status`，不混入无关草稿或临时脚本。
   - 全仓主版本号以根 `Cargo.toml` 的 `[workspace.package].version` 为唯一真相源，受控同步范围见 `scripts/version.mjs`；**严禁手工逐个修改版本号文件或绕过脚本直接 `git tag`**。`official-plugins/*/zfw.toml` 独立版本化，不得跟随主版本覆盖。
   - 完成面向用户的新功能、Bug 修复、性能优化或可见 UI/行为改动准备收尾提交时，**必须加载 [`.agents/skills/version-release/SKILL.md`](.agents/skills/version-release/SKILL.md)** 走完整闭环；纯文档（`docs:`）、纯测试（`test:`）、仓库工程基建及开发中 WIP 提交跳过发版。`0.x` 阶段未经用户明确指令严禁升至 `1.0.0`。
4. **多面一致性铁律（Hit Every Surface）**：涉及后端能力、协议字段或桌面端可见功能改动时，必须同步核对并保持对齐：Rust Service（`zf-workbench`）↔ Tauri Commands（`apps/desktop/src-tauri/src/commands.rs`）↔ 远端 SSH/WSL RPC（`apps/desktop/src-tauri/src/remote/`）↔ 前端 `apps/desktop/src/api.ts` & `types.ts` ↔ 浏览器高仿真预览 `apps/desktop/src/preview/mockBackend.ts`（或 `mockBotBackend.ts`）↔ 双语字典 `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts`。
5. **SQLite 向前兼容迁移红线**：在 `zf-store` / `zf-usage` / `zf-bot` 中新增或调整表字段时，**必须**同步在既有增量迁移入口（如 `crates/zf-store/src/store.rs` 的 `ALTER TABLE ... ADD COLUMN` 迁移逻辑）中补齐幂等迁移，绝不能只改 `CREATE TABLE` 导致存量用户库升级崩溃。
6. **状态同步与 React 纯度铁律**：
   - 严禁在任何提前 `return` 之后调用 React Hooks（`useState`、`useMemo`、`useCallback`、`useEffect` 等）。
   - 派生状态在渲染期直接计算，状态更新归属触发事件，避免无理由 `useEffect` 同步回写导致更新循环。
   - 实时流式消息与后端快照对账时，禁止用旧快照覆盖正在进行的实时流或导致乐观发送消息双浮/消失（遵循 `flowSessionStore` 与 `optimisticHumanMessage` 现有约定）。
7. **跨平台与 Windows 子进程红线**：
   - macOS、Windows、Linux 为同等一等公民；不假设工作区必为 Git 仓库或 Worktree，不硬编码路径分隔符。
   - **杜绝 Windows Release 黑色命令行弹窗**：同步子进程统一用 `zf_vault::proc::hidden_command(program)`（禁裸 `std::process::Command::new`）；异步 `tokio::process::Command` 统一调用 `zf_runtime_kit::proc::configure_isolated_command` 或在 `#[cfg(windows)]` 下设 `CREATE_NO_WINDOW`（`#[cfg(test)]` 除外，macOS/Linux 开发期不可复现，新增子进程必须自查）。
   - **快捷键与输入法**：快捷键统一在 `apps/desktop/src/platform/shortcuts.ts`（`SHORTCUTS` + `matchesModKey`）注册与展示，禁硬编码 `e.metaKey`；所有 Enter 发送/提交输入框必须接入 `apps/desktop/src/utils/ime.ts`（`useImeCompositionGuard`），防止中文/日文输入法选词误发。
8. **单文件膨胀治理**：仓库中已有超 2,500 行的历史大文件受 `scripts/guardrails.mjs` 棘轮锁定（只降不升）；新增功能应按领域拆分独立模块，禁止继续往巨型文件堆砌新特性。

---

## 三、Modern UI 设计与去 AI 味红线摘要

完整规范以 [`docs/design/design-system.md`](docs/design/design-system.md) 与 [`apps/desktop/src/styles/tokens.css`](apps/desktop/src/styles/tokens.css) 为唯一真相源，以下为不可破底线：

- **设计方向**：沉静、精密、克制、有呼吸感（建筑制图桌 + 精密纸面仪器）。界面外壳（侧栏、标题行、工具条、卡片壳）彻底安静退后，色彩与视觉丰富度只留给 **1–2 个真实内容焦点**（工作流拓扑画布、工程度量主图、审批/Diff 正文）。
- **Desk + Below-Titlebar Sheet 架构**：无顶部菜单栏，左上角**无应用 Logo 与品牌文字**；`<SheetHeader>`（`44px` / 紧凑 `40px`）坐落底座 `--zf-bg-app` 上无底边线，圆角白纸 `.zf-sheet-paper` 从其正下方浮起；侧栏收起即全隐藏；全站零十字分割线、零纸内 `.zf-view-rail` 竖轨、零内容容器 `padding: 0` 贴边拉扁。
- **反 AI 味与反话痨文案铁律（硬约束）**：
  - **严格限制解释性文字**：控件名称与上下文能说明白的，**默认零副标题、零说明行、零引导横幅**。表单/开关确需说明时最多 **1 句 ≤ 24 个汉字（单行）**直写后果或格式；弹窗正文最多 1–2 句；空状态最多 1 句（≤ 16 字）+ 1 个行动按钮；占位符 2–6 字；已有文字标签的按钮禁复读 Tooltip。
  - 禁用紫蓝渐变、渐变字、彩色发光（colored glow）、毛玻璃光球、霓虹边框、Emoji 图标、`✨` 闪星表征 AI、感叹号（`!`/`！`）、迎宾口号与营销吹捧词、`PRO`/`New`/`Beta` 闪烁徽标、统计卡装饰火花图与彩虹柱图。
- **三层 Tokens 与排版**：业务 CSS/TSX 严禁硬编码 `#hex` / 语义 `rgba` / 阴影，严禁借用无关语义色 Token；亮色发丝线 `6%`/`10%`，主按钮柔和信号蓝且全主题亮暗对比度 ≥ `4.5:1`；全站严禁 `< 11px` 字号、仅用字重 `400`/`500`/`600`、禁斜体与全大写大字距标签；数字统一 `.zf-tabular`；短文案无句号，加载态用省略号 `…`。
- **公共组件、友好名称与交互**：严禁原生 `<select>`（统一 `components/ui/Select`）；浮层走 Portal 并接入 `modalStack`；画布统一平滑贝塞尔/大圆弧与开放 V 尖；图标统一 `lucide-react`（`13–16px`、`strokeWidth={1.5}`）；所有运行时与模型名必须经 [`apps/desktop/src/utils/runtimeDisplay.ts`](apps/desktop/src/utils/runtimeDisplay.ts) 映射友好名；禁 `transition: all` 与布局属性动画，保留 `prefers-reduced-motion`、`:focus-visible` 与 `overscroll-behavior: contain`；所有用户可见文案接入 `useI18n()` 并保持 `zh-Hans.ts`/`en.ts` 键完全同步。

---

## 四、测试纪律与权威校验命令

- **分层测试原则**（详读 [`docs/engineering/testing-and-verification.md`](docs/engineering/testing-and-verification.md)）：
  - 核心不变量（引擎状态机/DAG、安全与 Hook 拦截、金库防篡改、SQLite 迁移、协议/RPC/解析器、Worktree 安全、关键前端状态 Store）必须写精准回归测试并先红后绿（RED → GREEN），优先向既有归属测试文件追加用例。
  - 纯视觉样式、静态文案、常量枚举与纯 mock 胶水不写脆弱单元测试，通过类型检查、静态护栏与浏览器实景验收证明。
  - 严禁固定 `sleep` 等待异步、严禁墙钟耗时断言、严禁 `mock.module` 跨文件污染与依赖生产 `$ZF_HOME`/外网。
- **迭代期定向跑，收口前跑变更面门禁**：

| 场景 | 命令 | 说明 |
| --- | --- | --- |
| 静态工程护栏（增量 / 全仓） | `node scripts/guardrails.mjs --changed` / `node scripts/guardrails.mjs` | 校验 i18n、防 AI 味文案、文档路径、CSS Tokens、原生 `<select>`、Windows 子进程与文件大小棘轮 |
| 前端类型检查与构建 | `cd apps/desktop && npx tsc --noEmit && npm run build` | 每次前端/样式改动必跑（0 errors） |
| 前端逻辑单测 | `cd apps/desktop && bun test`（定向：`bun test tests/<name>.test.ts`） | 新 worktree 首次需先 `yarn install --frozen-lockfile` |
| Rust 编译与定向单测 | `cargo check -p <crate>` / `cargo test -p <crate> <filter>` | 涉及桌面宿主额外跑 `cargo check -p zf-workbench -p zeroflow-desktop` |
| 桌面后端端到端测试 | `cargo test -p zeroflow-desktop --test desktop_backend_e2e` | 改动宿主命令、会话或事件流时跑 |
| 脚本与版本一致校验 | `node --test scripts/guardrails.test.mjs scripts/version.test.mjs` 与 `node scripts/version.mjs check` | 改动脚本或发版前必跑 |
| 浏览器高仿真预览 | `cd apps/desktop && npm run dev`（访问 `http://localhost:1420`） | 亮暗双模式 × 中英双语实景核查，零真实数据污染 |

---

## 五、按需深潜文档与开发者 Skills 导航

| 任务场景 | 必读文档 / 必加载 Skill |
| --- | --- |
| 界面设计、文案精简、去 AI 味、主题与组件样式 | [`docs/design/design-system.md`](docs/design/design-system.md) |
| 桌面端 UI 实景预览走查与九步去 AI 味验收 | [`.agents/skills/verify-desktop-ui/SKILL.md`](.agents/skills/verify-desktop-ui/SKILL.md) |
| 新增/修改后端命令、IPC/远端 RPC、SQLite 迁移、状态同步 | [`docs/engineering/architecture-and-parity.md`](docs/engineering/architecture-and-parity.md) |
| 跨平台子进程/路径/快捷键/IME/SSH 延迟与 Rust 稳健性 | [`docs/engineering/cross-platform-and-runtime.md`](docs/engineering/cross-platform-and-runtime.md) |
| 编写/重构/排障 Rust 或前端测试与反模式自查 | [`docs/engineering/testing-and-verification.md`](docs/engineering/testing-and-verification.md) + [`.agents/skills/testing-discipline/SKILL.md`](.agents/skills/testing-discipline/SKILL.md) |
| 提交代码或结束任务前多面一致性与护栏自检 | [`.agents/skills/change-preflight/SKILL.md`](.agents/skills/change-preflight/SKILL.md) |
| 面向用户交付收尾、升版、写中文 CHANGELOG 与打本地 Tag | [`.agents/skills/version-release/SKILL.md`](.agents/skills/version-release/SKILL.md) |
| 系统架构设计背景与历史拍板原因 | [`docs/design/README.md`](docs/design/README.md) + [`docs/adr/README.md`](docs/adr/README.md) |

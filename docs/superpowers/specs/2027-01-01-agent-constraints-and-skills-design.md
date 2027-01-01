# ZeroFlow Agent 工程约束、设计体系、测试规范与开发 Skills 完善设计规格

- 日期：2027-01-01
- 范围：重构 ZeroFlow 仓库级工程约束体系、深化桌面端 Modern UI（含去 AI 味与反话痨规范）、补齐分层测试与反模式规范、新增开发者向 `.agents/skills/` 技能集，并落地零依赖静态工程护栏脚本与前端 `test` 脚本入口。
- 原则底线：100% 与 ZeroFlow 既有架构决策（`docs/adr/ADR-001` ~ `ADR-012`）、Desk & Below-Titlebar Sheet 设计体系、中文规范及 `version-release` 发版红线保持一致，绝不引入冲突技术栈或自相矛盾约束。

---

## 一、背景与调研输入

### 1.1 参考标杆项目精华提炼与冲突剔除

本次设计吸收了 5 个代表性开源 Coding Agent 桌面工作台项目及 `unslop` 设计方法论的实战经验，同时显式剔除与 ZeroFlow 架构或理念相冲突的做法：

| 参考来源 | 吸收并本地化到 ZeroFlow 的精华 | 明确剔除（防止自相矛盾） |
| --- | --- | --- |
| **t3code**（`pingdotgg/t3code`） | 根 `CLAUDE.md` 单行 `@AGENTS.md` 单一真相源；「先修根因再加 UI/开关」「保护核心路径」「不隐瞒代价」工程品味；「触达每个面（Hit Every Surface）」多端同步契约；隔离数据保护与实景预览验收技能 | Electron / Mobile / Effect-TS / `vp` 工具链 / 禁 `useMemo` 的 React Compiler 约定 |
| **Alma**（`yetone/alma`） | 流式消息与快照对账不回退、乐观消息身份键防双浮（契合 ZeroFlow 既有 `flowSessionStore` 与 `optimisticHumanMessage`）；SQLite `ALTER TABLE` 增量向前兼容迁移铁律；历史深坑沉淀 | 「改完自动 `git push` + 自动推 Tag 发版」（严违 ZeroFlow 禁自动推送红线）；Go/MyGo 重写 |
| **Orca**（`stablyai/orca`） | 根 `AGENTS.md` 精炼高信噪比 + 二层专题文档按需深潜（渐进披露）；清晰的测试反模式清单（Test Anti-Patterns）；跨平台三端细则（快捷键/路径/SSH 延迟容忍/非 Git 普通目录）；沉静 UX 规则（文案不过度宣称、耗时分层反馈、静默退路、安全确认面隔离）；进程/临时文件卫生 | 「默认不写测试、删掉大批量单测」的极端策略（ZeroFlow 核心引擎/金库/Hook 必须保有高信噪比自动化测试） |
| **Kettu**（`KettuAI/Kettu`） | UI 全交互状态（Loading/Empty/Error/Hover/Focus/Active/Disabled）与双模式/宽窄屏/双语核查；Token 语义角色专一性（绝不借色）；IME 输入法防误发铁律；大文件行数棘轮（Ratchet）与静态工程护栏脚本 | 英文注释/英文提交规范（ZeroFlow 全中文约定）；Electron / Tailwind / shadcn / Zustand / Hugeicons 栈 |
| **OpenCode**（`anomalyco/opencode`） | 边界一次校验（Validate once at the boundary）、不为单次逻辑过早抽象的编码品味；Rust 锁作用域与性能纪律；针对 `bun test` / Windows 进程与文件锁的慢测/flaky 专项指南 | OpenCode Desktop（Rune）零自动化测试政策；`dev` 默认分支与 Changesets |
| **unslop**（Damir Sokolovsky `@heydamir`，CC BY 4.0） | 丰富度归位（外壳彻底安静，色彩与细节只留给 1–2 个真实内容焦点）；完整「去 AI 味（Signs of Slop）」红线；**强力限制 AI 在界面中写大量解释性文字的文案预算与反话痨铁律**；图表主次层级与统计卡去装饰化；CJK 排版行高/字距/全角标点细则；九步 Redline 审美自查顺序与「去模板化检验」 | 营销落地页 Hero 生成图与 Story 视频录制流程（ZeroFlow 聚焦工程桌面工作台，不照搬落地页规则） |

### 1.2 ZeroFlow 现状基线核查（已实测）

通过直接审计仓库代码、文档与测试现状，确认以下需解决的真实缺口：

1. **根 `AGENTS.md` 结构失衡且存在坏链**：当前约 70% 篇幅聚焦桌面端视觉细则，缺少 Rust 后端分层、全链路多端联动、SQLite 迁移、测试命令与跨平台总纲；包含 3 处失效的本机/跨盘绝对路径（第 29、48、112 行）；缺少根 `CLAUDE.md` 桥接。
2. **测试命令与纪律缺位**：仓库已有 25+ Rust crate/plugin 共 650+ 测试、`apps/desktop/tests/` 下 15 个 `bun:test` 前端逻辑测试、`scripts/version.test.mjs`（9/9 通过）与 `packages/zeroflow-plugin-sdk/test/sdk.test.mjs`，但 `apps/desktop/package.json` 缺少 `"test": "bun test"` 入口，且新 worktree 下需先 `yarn install --frozen-lockfile` 才能完整运行前端测试。
3. **已有优秀基础设施未制度化**：`apps/desktop/src/utils/ime.ts`（`useImeCompositionGuard`）、`apps/desktop/src/platform/shortcuts.ts`（`SHORTCUTS` + `matchesModKey`）、`crates/zf-store/src/store.rs`（`ALTER TABLE` 幂等迁移）均已落地，但尚未上升为强制约束。
4. **红线缺乏机械校验**：实测存量中 `zh-Hans.ts` 与 `en.ts` 各 506 键零差集、i18n 文案 0 感叹号 / 0 装饰 Emoji、业务 CSS 0 处 `transition: all`、TSX 0 处真实原生 `<select>`（仅 1 处注释提及）、业务 CSS 仅 1 处 `< 11px` 和 17 处历史 `#hex`、非测试 Rust 代码中有 7 处待收口历史裸 `Command::new`——非常适合通过轻量静态脚本 + 存量棘轮实现「今日即全绿、明日零新增」。
5. **仓库开发技能单薄**：`.agents/skills/` 目前仅有 `version-release` 1 个技能，急需补齐 UI 实景验收、测试纪律、提交前多面自检 3 个高频技能。

---

## 二、总体架构与文件清单

严格坚持**「单一真相源 + 主文档精炼高信噪比 + 二层专题按需深潜 + 仓库开发技能与产品内置技能严格隔离」**。

```text
ZeroFlow/
├── CLAUDE.md                                      # 【新增】极简单行 @AGENTS.md 桥接文件
├── AGENTS.md                                      # 【重构】约 150-180 行高信噪比主规则书（全相对路径，零重复）
├── docs/
│   ├── design/
│   │   └── design-system.md                       # 【增强】保留原 Desk&Sheet 体系，融入 unslop 去 AI 味、反话痨文案预算、交互状态与延迟分层
│   └── engineering/                               # 【新增】仓库开发向深度工程参考（按需查阅）
│       ├── architecture-and-parity.md             #   架构边界、多面联动契约、SQLite 迁移、状态同步、$ZF_HOME/daemon 保护、大文件治理
│       ├── testing-and-verification.md            #   分层测试金字塔、准入 5 问、反模式清单、禁 sleep/墙钟耗时、Windows 坑与命令矩阵
│       └── cross-platform-and-runtime.md          #   macOS/Win/Linux 三平台细则、CREATE_NO_WINDOW、shortcuts、IME、非 Git 目录、SSH 延迟、Rust 纪律
├── .agents/skills/                                # 【扩展】仓库开发 Agent 技能（严禁与 builtins/skills/ 混淆）
│   ├── version-release/                           # 【保持】既有发版技能，双向链接对齐
│   ├── verify-desktop-ui/SKILL.md                 # 【新增】桌面端预览与实景 UI 验收 + 九步去 AI 味红线自查技能
│   ├── testing-discipline/SKILL.md                # 【新增】高质量测试编写、RED→GREEN 与 flaky/反模式排查技能
│   └── change-preflight/SKILL.md                  # 【新增】改动收口、多面一致性核对与护栏自检技能
├── scripts/
│   ├── guardrails.mjs                             # 【新增】零依赖 Node ESM 静态工程护栏（全仓棘轮 + --changed + --update-baseline）
│   ├── guardrails.baseline.json                   # 【新增】存量棘轮基线（只降不升）
│   └── guardrails.test.mjs                        # 【新增】guardrails.mjs 单元测试（node --test）
└── apps/desktop/package.json                      # 【微调】新增 "test": "bun test" 脚本
```

### 严格边界声明

1. **绝不修改产品运行时内置资产**：`builtins/agents/`、`builtins/skills/`、`official-plugins/` 属于 ZeroFlow 产品分发给工作流智能体使用的内容，与仓库开发约束 `.agents/skills/` 职责完全独立，本次零改动。
2. **本次改动不触碰业务源码行为**：历史存量 CSS/Rust 棘轮项仅登记在 `scripts/guardrails.baseline.json` 锁定上限（不趁机修改业务逻辑文件），确保本次变更聚焦、可控、零回归风险。
3. **本次不发产品版**：按 `.agents/skills/version-release/SKILL.md` 判定矩阵，本次属于仓库工程规范、文档、开发技能与本地校验脚本改造，不涉及面向终端用户的功能/UI/行为变更，收尾跳过升版与打 Tag。

---

## 三、各模块详细规格

### 3.1 根 `CLAUDE.md` 与重构后的 `AGENTS.md`

- **`CLAUDE.md`**：精简为指向单一真相源的桥接说明 + `@AGENTS.md`，禁止在 `CLAUDE.md` 独立维护规则副本。
- **`AGENTS.md`**（目标 150–180 行，全部使用仓库相对路径）：
  1. **一、核心定位与工程品味**：
     - 技术栈与核心支柱（对齐 ADR-001~012：双核分离、CLI 优先 + 3 工具 `zeroflow-ui` MCP、宿主真相金库 + `.zeroflow/` 只读镜像、零端口面 IPC、仅静态链接 3 核心插件 + 动态热加载 ZPF 插件 + 独立版本化 `.zfw`）；
     - 5 条工程品味准则：先修根因再加 UI/开关；边界一次校验、内部强类型；不为单次逻辑过早抽象；保护核心热路径（启动、切会话、发消息、流式渲染）；诚实汇报代价与未测路径（Don't bury the cost）。
  2. **二、不可谈判的工程红线**：
     - 全中文规范（对话、文档、代码注释、CHANGELOG）；
     - 保护生产 `$ZF_HOME` 与运行中 ZeroFlow / `zf daemon`（隔离测试目录、禁按名 `pkill`）；
     - Git 与版本发版红线（禁自动 `git push`；统一走 `node scripts/version.mjs` 与 `.agents/skills/version-release/SKILL.md`；`0.x` 禁擅升 `1.0.0`）；
     - 多面一致性铁律（Hit Every Surface）：后端协议/命令变更同步核对 `commands.rs` ↔ 远端 SSH/WSL RPC ↔ `api.ts` / `types.ts` ↔ `preview/mockBackend.ts`（或 `mockBotBackend.ts`）↔ 双语 `i18n`；
     - SQLite 向前兼容迁移红线（改表结构必须在 `crates/zf-store/src/store.rs` 等迁移入口补幂等 `ALTER TABLE`）；
     - 状态同步与 React 纯度红线（不以旧快照覆盖实时流式消息；乐观消息按发送身份键对账防双浮；严禁条件 `return` 后调 Hooks；派生状态渲染期计算，禁无理由 `useEffect` 写回循环）；
     - 跨平台红线（Windows `CREATE_NO_WINDOW` 双通道；快捷键统一走 `apps/desktop/src/platform/shortcuts.ts`；回车发送必须接 `apps/desktop/src/utils/ime.ts` 的 `useImeCompositionGuard`；兼容非 Git 普通目录工作区）；
     - 单文件膨胀红线（存量巨型文件受棘轮锁定，新增功能按领域拆分独立文件）。
  3. **三、Modern UI 设计与去 AI 味红线摘要**：
     - 精炼保留 ZeroFlow 全部核心视觉规则（Desk + Below-Titlebar Sheet、反十字线、四级表面、三层 Tokens 禁硬编码、柔和信号蓝 ≥4.5:1、CJK ≥11px 与字重 400/500/600、禁原生 `<select>`、画布平滑曲线、`runtimeDisplay.ts` 友好名称映射、动效禁 `transition: all` + 滚动隔离 + 无障碍）；
     - **显式加入「去 AI 味与反话痨文案铁律」**：默认不写解释性文字，严格遵守文案字数/行数预算（禁止大段副标题、教学小作文、自明开关解释、感叹号、Emoji 图标、营销吹捧词与重复提示框）；完整规范见 `docs/design/design-system.md`。
  4. **四、测试纪律与权威校验命令表**：
     - 明确核心不变量必测 + RED→GREEN + 拒绝低价值 UI/mock 脆测试 + 禁 `sleep`/墙钟耗时断言；
     - 给出迭代期定向命令与提交前门禁速查表（含 `node scripts/guardrails.mjs`、`cargo test -p <crate>`、`cd apps/desktop && bun test`、`npm run build`、`node --test scripts/version.test.mjs`、`node --test scripts/guardrails.test.mjs`）。
  5. **五、深潜参考文档与开发者 Skill 导航**：
     - 表格清晰映射「遇到什么任务 → 读哪份 `docs/engineering/*` 或加载哪个 `.agents/skills/*`」，并注明 `.agents/skills/` 与 `builtins/skills/` 的边界。

---

### 3.2 `docs/design/design-system.md` 深化规格（融入 `unslop` 去 AI 味与反话痨铁律）

保留原有第一至第八章的 Desk & Sheet 核心架构、四级表面与柔和信号蓝体系，通过无冲突增补以下章节/条文完成升级（文末保留对 Damir Sokolovsky `@heydamir` `unslop` 方法论的 CC BY 4.0 启发致谢）：

1. **去 AI 味总原则（Anti-Slop Principles）**：
   - **丰富度归位**：界面外壳（侧栏、标题行、工具条、卡片壳、空背景）保持彻底安静；视觉丰富度与色彩只留给 **1–2 个真实内容焦点（Moments）**——工作流画布拓扑、工程度量主图、待审批/Diff 正文。
   - **严禁 AI 味视觉症状（Signs of Slop）**：
     - 色彩与表面：禁紫蓝/粉紫渐变背景、渐变文字、彩色发光阴影（colored glow）、背景径向光晕与毛玻璃光球（blobs）、霓虹高对比描边、毛玻璃白内高光卡；
     - 图标与徽标：禁任何 Emoji 充当导航图标/标题装饰/状态或数字旁缀饰（如 `18 👤`），禁 `✨` 闪星图标代表 AI，禁机器人/发光大脑/电路装饰图；统一使用 `lucide-react` 固定尺寸（`13–16px`）与 `1.5` 线宽、同列等宽对齐、颜色继承文本语义角色；数量与元信息优先用安静等宽文字或键帽，非必要不套发光大药丸；禁 `PRO` / `New ✨` / `Beta 🚀` 闪烁徽标；
     - 统计卡与图表层级：统计砖只放「标签 + 主数字 + 对比基准」，**严禁塞装饰性火花图、迷你柱状图或无关装饰图标**；同屏图表必须有主次层级（一张大主图配紧凑列表/排行，禁止并排放置多张等大雷同图；每张图仅一个主强调色，禁彩虹柱与发光柱）；避免整屏堆满完全等宽等高的机械模板卡；
     - 动效去 Slop：禁非实时状态的 `animate-pulse` / `animate-ping` / 呼吸发光 / 浮动循环 / 卡片 `hover:scale` 弹跳放大 / `transition: all`，严禁动画化 `width` / `height` / `top` / `left` / `margin`。
   - **去模板化自检（Template Check）**：若将产品名替换为任意其他工具后界面毫无违和感，说明退化成了通用模板——需检查是否正确体现了 ZeroFlow 的 Desk + Below-Titlebar Sheet、6% 发丝线与带柔和外环的 `6px` 实时状态点。

2. **UI 文案预算与反话痨铁律（核心硬约束：严格限制 AI 写大量解释性文字）**：
   - **默认零解释原则**：控件名称、图标与上下文已经说清楚的事情，**禁止**再配副标题、说明段落、教学提示或引导横幅。只有当「不说明会导致误操作、不可逆后果或非显而易见的隐藏规则」时，才允许补充极短提示。
   - **分位置硬性文案预算表**：

     | UI 位置 | 严格预算上限 | 严禁出现的反模式 |
     | --- | --- | --- |
     | 页面 / Sheet 标题行 | 仅页面身份名（2–6 字） | 在标题行塞副标题、功能简介或状态小作文 |
     | 分组标题（Section Heading） | 2–6 字短标题 | 标题上方堆无意义小号眉标（kicker）、下方硬加 2 行分组介绍 |
     | 表单字段 / 开关说明 | **默认省略**；确需说明最多 **1 句 ≤ 24 个汉字（单行）**，仅写后果或格式 | 给自明开关写科普（如“开启后将切换为深色模式以保护视力”） |
     | 弹窗 / 确认框正文 | 最多 **1–2 句**直指决策对象与不可逆后果 | 背景故事、教育口吻、多段免责声明 |
     | 输入框 Placeholder | 2–6 字动作或具体格式示例（如 `搜索`、`0.2.0`） | `请输入关键词以搜索项目、会话或节点…` 等冗长句式 |
     | 空状态（Empty State） | **1 句简短陈述（≤ 16 字）+ 1 个直接行动按钮** | 三段鼓励小作文 + 多条次要解释 + 装饰大图 |
     | 信息横幅（Banner / Callout） | 非告警/阻断默认不放；同视图最多 1 处 | 每个分区顶上挂蓝色/黄色“提示/说明/小贴士”大框 |
     | Tooltip | 仅用于纯图标按钮或被截断文本的完整显示 | 给已有清晰文字标签的按钮复读 Tooltip |

   - **反复读与反吹捧**：禁止把标题换种说法在副标题复读；禁用感叹号（`!` / `！`）、迎宾口号（“欢迎回来”）、营销吹捧词（“一站式”“无缝”“赋能”“AI 强力驱动”）；数值涨跌必须带对比基准（如 `+12% 较上月`），同屏数字格式统一并配 `.zf-tabular`。
   - **文案诚实性（借鉴 Orca）**：未拿到真实状态前使用中性进行时（如「保存中…」「检测中…」），严禁提前宣称结果动词（“已保护”“已跳过”“已验证”）。

3. **交互完整性、耗时分层反馈、安全确认面与跨平台/性能细则**：
   - **全状态完整度**：Loading / Empty / Error（持久行内可重试 vs 瞬时 Toast）/ Hover / Focus-visible / Active / Disabled；验证亮暗双模式、窄宽窗口、少/多数据与中英双语。
   - **耗时分层反馈与 SSH 延迟友好**：`0–100ms` 无态；`100ms–1s` 立即禁用防重复提交；`1–3s` 禁用 + 加载态（延迟 ~200ms 呈现，兼顾本地零闪烁与 50–200ms SSH 延迟，切换文案须固定宽度防抖动）；`3s+` 阶段性进度。
   - **安静退路与安全审批面**：取消/关闭/放弃按钮采用轻量中性风格，不用破坏色，不标快捷键键帽（`Esc` 照常工作）；审批/权限/插件信任确认面隔离插件主题覆写，自动弹出时安全接管焦点防误敲回车误确认。
   - **CJK、IME、快捷键与 i18n 铁律**：正文行高 `1.5–1.7`，小字 `letter-spacing: 0`，短文案无句号、多句保留规范全角标点；回车提交统一接入 `apps/desktop/src/utils/ime.ts`（`useImeCompositionGuard`）；快捷键统一在 `apps/desktop/src/platform/shortcuts.ts` 注册；所有用户可见文案接入 `useI18n()` 并保持 `zh-Hans.ts`/`en.ts` 键 100% 同步。
   - **渲染纯度与规则未覆盖决策阶梯**：派生状态在渲染期直接计算，避免无理由 `useEffect` 同步回写；未覆盖场景依次遵循「邻近同类组件 → `components/ui/` 原语 → `tokens.css` 语义角色（五主题亮暗同步扩展，不借用无关色）→ 询问用户」。

---

### 3.3 深度工程文档规格（`docs/engineering/`）

1. **`docs/engineering/architecture-and-parity.md`**：
   - Rust Workspace 12 个 crate、16 个 ZPF 能力插件与 `apps/desktop` 职责地图及依赖方向（明确仅静态链接 `zf-hook-builtin` / `zf-vcs-git` / `zf-checker-builtin` 3 个核心必须插件，其余动态热加载；`official-plugins/*.zfw` 独立版本化）。
   - **全链路多面联动核对表**：列明新增或修改命令/字段/视图时必须同步核对的 6 个切面（Rust Service → Tauri `commands.rs` → 远端 SSH/WSL RPC `src-tauri/src/remote/` → 前端 `api.ts`/`types.ts` → 预览 `mockBackend.ts`/`mockBotBackend.ts` → 双语 `i18n`）。
   - **数据与状态不变量**：
     - SQLite WAL 幂等迁移规范（以 `crates/zf-store/src/store.rs` `ALTER TABLE` 模式为准，新增列必须有默认值或允许 NULL 并兼容老库）；
     - 宿主真相金库 `$ZF_HOME/vaults/` 唯一真相与 `.zeroflow/` 单向镜像；
     - 前端流式增量与快照对账规范（不以旧快照覆盖实时流式态、乐观消息按发送身份键合并防双浮、广播重置事件与正常完成事件语义分离）；
     - 保护生产 `$ZF_HOME` 与常驻 `zf daemon`（零 TCP/UDP 端口面，本地开发/测试使用独立目录，严禁 `pkill` 误杀用户实例）。
   - **单文件膨胀治理**：说明 2,500 行棘轮机制与向旁侧子模块拆分的新增代码原则。

2. **`docs/engineering/testing-and-verification.md`**：
   - **分层测试金字塔**：Rust 单元/集成测试（`cargo test -p <crate>`）、Tauri 后端端到端测试（`cargo test -p zeroflow-desktop --test desktop_backend_e2e`）、前端纯逻辑/状态测试（`cd apps/desktop && bun test`）、SDK/脚本测试（`node --test scripts/version.test.mjs` / `guardrails.test.mjs`）、浏览器高仿真预览实景验收（`http://localhost:1420`）。
   - **测试准入 5 问与分层归属**：
     - 必写精准测试（先红后绿）：状态机与 DAG 调度/环检测、安全与 Hook 拦截、金库防篡改与 BLAKE3、SQLite 迁移与持久化、协议/RPC/DSL 解析器、Worktree 与 Git 安全、关键前端状态机/Store（如 `flowSessionStore`、`modalStack`、`edgeRouter`、`optimisticHumanMessage`）；
     - 不写脆弱单测（改由编译 + 护栏 + 实景验证证明）：纯 CSS 样式与布局、静态文案、常量与枚举盘点、仅断言 mock 被调用的胶水测试、第三方库自带行为。
   - **测试反模式禁令（Test Anti-Patterns）**：禁固定 `sleep` 与轮询等待（用条件事件/channel/确定性同步）、禁脆性墙钟耗时断言（如 `< 500ms`）、禁复制生产逻辑充当预期 oracle、禁 `mock.module` 跨文件污染、禁依赖外网或生产 `$ZF_HOME`、禁为单个一行业务修复新建孤立测试文件（优先扩展归属模块测试）。
   - **Windows 与 Worktree 踩坑清单**：临时目录销毁前先释放文件与 SQLite 句柄防 `EBUSY`；限制子进程并发与超时；新 worktree 运行前端测试前确认 `apps/desktop/node_modules` 已通过 `yarn install --frozen-lockfile` 安装；明确 `packages/zeroflow-plugin-sdk/test/sdk.test.mjs` 依赖同级 `ZeroPluginFW` 目录。
   - **迭代期定向验证 vs 提交前收口验证命令表**。

3. **`docs/engineering/cross-platform-and-runtime.md`**：
   - macOS / Windows / Linux 三平台一等公民细则：
     - Windows 子进程 `CREATE_NO_WINDOW` 同步（`zf_vault::proc::hidden_command`）与异步（`zf_runtime_kit::proc::configure_isolated_command`）完整规范及豁免边界；
     - 路径规范化（禁硬编码 `/` 与 `\`、处理 Windows 大小写与长路径/8.3 短路径、不假设工作区必为 Git 仓库或 Worktree）；
     - 快捷键与窗口控制（统一 `apps/desktop/src/platform/shortcuts.ts` 与 `os.ts`，macOS 原生红绿灯避让 vs Win/Linux 右上角三键）；
     - IME 输入法守卫（`useImeCompositionGuard`）；
     - 远端 SSH / WSL 延迟容忍（50–200ms 延迟下交互、防重与加载反馈）。
   - Rust 后端工程稳健性约定：`cargo clippy` 零告警、锁作用域最小化（绝不跨 `.await` 或在 `if let`/`match` 头持锁）、边界一次校验、审慎使用 `unsafe`。

---

### 3.4 新增三套仓库开发者 Skills（`.agents/skills/`）

严格遵循 `writing-skills` 规范：YAML frontmatter 仅写 `name` 与第三人称/触发条件型 `description`（不剧透流程步骤，确保 SDO 发现与强制通读正文），正文短小精悍、含决策流/命令范例/常见借口反制表：

1. **`.agents/skills/verify-desktop-ui/SKILL.md`**
   - 触发条件：修改 ZeroFlow 桌面端 UI、样式、主题、布局、画布、弹窗或文案后，需要进行浏览器预览验收或去 AI 味（unslop）打磨时加载。
   - 核心内容：
     - 安全预览启动（复用或启动 `apps/desktop` Vite 开发服 `http://localhost:1420`，基于 `mockBackend` / `mockBotBackend` 隔离验证，绝不污染 `$ZF_HOME`）；
     - **九步去 AI 味 Redline 自查**（间距 → 色彩 → 图标 → 文案预算与砍废话 → CJK 排版 → 布局与反十字线 → 卡片/图表细节 → 视觉 → 动效）；
     - 四维实景矩阵验收（亮/暗双模式 × 中/英双语 × 宽/窄视口 × 控制台零报错 + `runtimeDisplay.ts` 友好名称 + IME/快捷键）；
     - 仅停止本轮自己启动的后台进程，严禁误杀用户运行中的 ZeroFlow 实例。

2. **`.agents/skills/testing-discipline/SKILL.md`**
   - 触发条件：为 ZeroFlow 编写、修改、加速或排查 Rust（`cargo test`）、前端（`bun test`）或脚本（`node --test`）测试，或修复 Bug 需要回归验证时加载。
   - 核心内容：
     - 测试准入 5 问（先判该不该写、写在哪一层）；
     - RED → GREEN 最小回归流程（优先向归属测试文件追加 case，而非单 Bug 单建文件）；
     - 反模式与防 flaky 核对清单（禁 `sleep` / 墙钟耗时 / `mock.module` 泄漏 / 生产代码作 oracle / Windows 句柄未释放）；
     - Worktree 依赖检查与定向运行命令表 + 常见借口反制表。

3. **`.agents/skills/change-preflight/SKILL.md`**
   - 触发条件：准备提交代码、结束一个功能或修复任务、或自审变更准备交付前加载。
   - 核心内容：
     - Diff 范围收敛与「不顺带扩大无关改动」检查；
     - ZeroFlow 六面一致性自检（Rust Service / Tauri IPC / Remote SSH·WSL / `api.ts` / `mockBackend` / `i18n` / SQLite 迁移）；
     - 执行 `node scripts/guardrails.mjs --changed` 与全仓检查 + 对应层级构建/测试（证据先行，诚实汇报未测路径与代价）；
     - 工作区洁净检查（无临时脚本/私密信息/未跟踪垃圾）；
     - 衔接判定：面向用户的改动必须转入 `.agents/skills/version-release/SKILL.md`，纯文档/测试/工程基建改动则跳过发版；严禁自动 `git push`。

---

### 3.5 静态工程护栏 `scripts/guardrails.mjs` 规格

纯 Node.js ESM（零第三方依赖，Node 20+ 可直接执行，风格与 `scripts/version.mjs` 完全一致）：

#### CLI 接口
- `node scripts/guardrails.mjs`：全仓校验（严格检查零容忍规则，并对存量棘轮规则校验「不得高于基线」，若有违规退出码 `1`，打印精确文件路径、行号、规则与修复提示；若某存量项已低于基线，提示可运行 `--update-baseline` 收紧基线）。
- `node scripts/guardrails.mjs --changed`：仅聚焦当前 git 变更文件（`git diff` + 未跟踪源码文件），对变更文件执行更快速的精准门禁。
- `node scripts/guardrails.mjs --update-baseline`：仅允许把 `scripts/guardrails.baseline.json` 中已减少的存量数值向下收紧（**拒绝自动放宽上限**，防止绕过棘轮）。
- `node scripts/guardrails.mjs --json`：输出机器可读 JSON 报告，便于后续 CI 或自动化接入。

#### 7 条高价值低误报规则

| 规则 ID | 检查范围 | 模式 | 当前实测基线 | 捕获什么问题 |
| --- | --- | --- | --- | --- |
| `i18n-key-parity` | `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts` | 全仓零容忍 | 0 差集（506 = 506） | 中英文字典键遗漏或拼写不一致 |
| `i18n-anti-slop` | `apps/desktop/src/i18n/messages/{zh-Hans,en}.ts` | 全仓零容忍 | 0 感叹号 / 0 Emoji | 拦截界面文案中的感叹号（`!`/`！`）与装饰性 Emoji（`✨`/`🚀` 等） |
| `docs-no-personal-paths` | `AGENTS.md`、`CLAUDE.md`、`.agents/`、`docs/{design,engineering,adr}/` | 全仓零容忍 | 重构后为 0 | 拦截 `/Users/`、`/Volumes/`、`C:\Users\` 等不可移植本机绝对路径 |
| `css-design-tokens` | `apps/desktop/src/styles/**/*.css`（排除 `tokens.css`） | `transition: all` 零容忍；`<11px` 与 `#hex` 走文件级棘轮 | `transition: all` = 0；`<11px` = 1；`#hex` = 17 | 防止硬编码颜色、低于 11px 极小字与 `transition: all` 回流 |
| `ui-no-native-select` | `apps/desktop/src/**/*.tsx`（忽略注释） | 全仓零容忍 | 0 | 防止引入原生 `<select>` 破坏 macOS WKWebView 定位与交互 |
| `rust-windows-no-window` | `crates/`、`plugins/`、`apps/desktop/src-tauri/src/` 非测试源码（排除 `proc.rs`、`#[cfg(test)]` 之后、`#[cfg(not(windows))]` 块及邻近已带 `CREATE_NO_WINDOW`/`configure_isolated_command` 的调用） | 文件级棘轮 | 历史 7 处登记锁定 | 拦截 Windows Release 下导致黑色命令行弹窗的新增裸 `Command::new` |
| `file-size-ratchet` | 仓库 `.rs` / `.ts` / `.tsx` / `.css` 源码（排除 `tests/` 与 `*.test.*`） | 阈值 2,500 行 + 存量文件级棘轮 | 锁定现有 >2,500 行文件当前行数 | 阻止巨型文件继续无限膨胀与新建超大单文件 |

#### 测试验证
- 新增 `scripts/guardrails.test.mjs`，使用 `node --test` 在临时目录构造正反例夹具，验证全部 7 条规则的检出能力、棘轮拒绝扩大/允许收紧逻辑与 `--changed` 模式。
- 在 `apps/desktop/package.json` 的 `scripts` 中补齐 `"test": "bun test"`。

---

## 四、Spec 自检（Self-Review）

- **占位符检查**：全文无 `TBD` / `TODO` / 含糊描述，所有路径、规则阈值、基线数值均来自本仓实测。
- **内部一致性检查**：
  - 全中文规范与现有 `AGENTS.md` / `version-release` 完全一致；
  - 严禁自动 `git push` 与 `version-release` 流程完全一致；
  - `.agents/skills/` 与 `builtins/skills/` 严格隔离；
  - `unslop` 反 AI 味与反话痨文案预算与 ZeroFlow 原有沉静精密 Desk & Sheet 方向完全同源；
  - 存量棘轮保证 `node scripts/guardrails.mjs` 落地当日即 100% 通过且不触碰无关业务代码。
- **范围检查**：聚焦工程约束、设计体系、测试规范、3 个开发者 Skill 与零依赖护栏脚本，可由单一清晰实施计划一步落地。

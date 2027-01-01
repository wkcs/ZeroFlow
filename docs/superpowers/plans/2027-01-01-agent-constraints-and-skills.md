# ZeroFlow Agent 工程约束、设计体系、测试规范与开发 Skills 实施计划

> **执行指引**：按任务顺序逐项推进；代码脚本严格执行 TDD（RED → GREEN → REFACTOR）；开发者 Skills 按 `writing-skills` 规范完成基线/压力合规验证；收尾前执行全量真实命令校验。

**目标**：建立与 ZeroFlow 现有 ADR-001~012、Desk & Sheet 设计体系、中文规范及 `version-release` 发版红线完全一致的仓库级工程约束体系，补齐 `unslop` 去 AI 味与反话痨文案预算、分层测试与反模式规范、三套高复用开发者 Skills 及零依赖静态工程护栏脚本。

**架构**：根 `CLAUDE.md`（`@AGENTS.md`）+ 精炼根 `AGENTS.md` 单一真相源；详细视觉与文案规范沉淀于 `docs/design/design-system.md`；架构/测试/跨平台深潜规范置于 `docs/engineering/`；仓库开发者向技能置于 `.agents/skills/`（严格隔离产品侧 `builtins/skills/`）；可机械化检查的红线由零依赖 Node ESM `scripts/guardrails.mjs` + 棘轮基线 `scripts/guardrails.baseline.json` 守门。

**技术栈**：Markdown、Node.js ESM（零第三方依赖，`node --test`）、JSON、Bun Test（`apps/desktop`）。

## 全局约束

- 对话、文档、代码注释统一使用中文；短文案与标题不加句末句号、不用感叹号。
- 文档内所有引用均采用仓库内相对路径，严禁出现 `/Users/`、`/Volumes/`、`C:\Users\` 等个人绝对路径。
- 绝不触碰 `builtins/`、`official-plugins/` 及任何产品业务 Rust/TSX 逻辑源码。
- 本次属于仓库研发规范与工程基建，按 `version-release` 规范跳过升版与打 Tag；严禁自动执行 `git push`。

---

### Task 1：创建根 `CLAUDE.md`、重构根 `AGENTS.md` 与增强 `docs/design/design-system.md`

**涉及文件**：
- 新建：`CLAUDE.md`
- 修改：`AGENTS.md`
- 修改：`docs/design/design-system.md`

**实施步骤**：
- [ ] **Step 1**：新建 `CLAUDE.md`，声明单一真相源并 `@AGENTS.md`。
- [ ] **Step 2**：重构 `AGENTS.md`（约 150–180 行）：保留并精炼全部既有工程与 UI 红线，新增核心理念与工程品味、多面一致性、SQLite 迁移、状态同步与 React 纯度、IME/快捷键/i18n、大文件棘轮、测试命令表、深潜文档与开发者 Skill 导航；清除原第 29/48/112 行 3 处失效绝对路径。
- [ ] **Step 3**：增强 `docs/design/design-system.md`：完整保留原有第 1–8 章结构，补强「去 AI 味（Anti-Slop）原则」「UI 文案预算与反话痨铁律」「交互全状态与耗时分层反馈（含 SSH 延迟）」「安静退路与安全审批面」「IME/快捷键/i18n/渲染纯度/规则未覆盖决策阶梯」，并标注 `unslop`（Damir Sokolovsky `@heydamir`，CC BY 4.0）启发致谢。
- [ ] **Step 4**：自检三份文档无失效链接、无绝对路径、与 ADR-001~012 和 `version-release` 零冲突。

---

### Task 2：编写三份深度工程参考文档（`docs/engineering/`）

**涉及文件**：
- 新建：`docs/engineering/architecture-and-parity.md`
- 新建：`docs/engineering/testing-and-verification.md`
- 新建：`docs/engineering/cross-platform-and-runtime.md`

**实施步骤**：
- [ ] **Step 1**：编写 `docs/engineering/architecture-and-parity.md`，覆盖 Rust Workspace 12 crate + ZPF 动静插件边界、六面联动契约表（Service / Tauri `commands.rs` / Remote SSH·WSL / `api.ts` / `mockBackend.ts` / `i18n`）、SQLite `ALTER TABLE` 幂等迁移规范、宿主真相金库与 `$ZF_HOME`/`zf daemon` 保护、前端流式与乐观消息状态不变量、大文件拆分策略。
- [ ] **Step 2**：编写 `docs/engineering/testing-and-verification.md`，覆盖 ZeroFlow 分层测试金字塔、测试准入 5 问、测试反模式禁令（禁 `sleep`/墙钟耗时/生产逻辑作 oracle/`mock.module` 泄漏/外网与生产目录依赖）、Windows 句柄与 Worktree `yarn install` 踩坑指南、定向与收口命令矩阵。
- [ ] **Step 3**：编写 `docs/engineering/cross-platform-and-runtime.md`，覆盖 macOS/Windows/Linux 三平台细则（`CREATE_NO_WINDOW` 同步与异步双通道、路径与非 Git 目录兼容、快捷键与窗口控制、IME 守卫、SSH/WSL 延迟容忍）与 Rust 稳健性纪律（`clippy` 零告警、锁作用域最小化、边界一次校验）。

---

### Task 3：以 TDD 实现零依赖静态护栏 `scripts/guardrails.mjs`、基线与 `package.json` 测试入口

**涉及文件**：
- 新建：`scripts/guardrails.test.mjs`
- 新建：`scripts/guardrails.mjs`
- 新建：`scripts/guardrails.baseline.json`
- 修改：`apps/desktop/package.json`

**对外接口契约（`scripts/guardrails.mjs` 导出供测试复用）**：
- `runGuardrails({ rootDir, changedOnly, changedFiles, baselinePath }) -> { ok, rules, summary, reducible }`
- `updateBaseline({ rootDir, baselinePath }) -> { updated, baseline, changes }`
- CLI：`node scripts/guardrails.mjs [--changed] [--json] [--update-baseline] [--init-baseline]`

**7 条内置规则**：
1. `i18n-key-parity`（全仓零容忍）
2. `i18n-anti-slop`（全仓零容忍：禁感叹号 `!`/`！` 与装饰 Emoji）
3. `docs-no-personal-paths`（全仓零容忍：扫描 `AGENTS.md`、`CLAUDE.md`、`.agents/`、`docs/{design,engineering,adr}/`）
4. `css-design-tokens`（`transition: all` 零容忍；非 `tokens.css` 的 `<11px` 与 `#hex` 走文件级棘轮）
5. `ui-no-native-select`（全仓零容忍，过滤注释后扫描 `apps/desktop/src/**/*.tsx`）
6. `rust-windows-no-window`（排除 `proc.rs`、`#[cfg(test)]` 之后、`#[cfg(not(windows))]` 与邻近已有 `CREATE_NO_WINDOW`/`configure_isolated_command` 的调用；历史项走文件级棘轮）
7. `file-size-ratchet`（阈值 2,500 行，排除 `tests/` 与 `*.test.*`；存量超大文件锁定当前上限，新超限文件报错）

**实施步骤**：
- [ ] **Step 1（RED）**：先编写 `scripts/guardrails.test.mjs`，覆盖全部 7 条规则正反例、存量棘轮（允许减少、拒绝超额、拒绝 `--update-baseline` 放宽）、`--changed` 增量模式及 CLI 退出码。运行 `node --test scripts/guardrails.test.mjs`，确认因 `scripts/guardrails.mjs` 尚未实现而失败。
- [ ] **Step 2（GREEN）**：实现 `scripts/guardrails.mjs`，并在 `apps/desktop/package.json` 的 `scripts` 中添加 `"test": "bun test"`。
- [ ] **Step 3**：运行 `node scripts/guardrails.mjs --init-baseline` 生成真实实测的 `scripts/guardrails.baseline.json`，审阅基线内容确认合理无误。
- [ ] **Step 4（验证 GREEN）**：运行 `node --test scripts/guardrails.test.mjs` 与 `node scripts/guardrails.mjs`，全部通过（退出码 0）。

---

### Task 4：编写并验证三套开发者向 Skills（`.agents/skills/`）

**涉及文件**：
- 新建：`.agents/skills/verify-desktop-ui/SKILL.md`
- 新建：`.agents/skills/testing-discipline/SKILL.md`
- 新建：`.agents/skills/change-preflight/SKILL.md`

**实施步骤**：
- [ ] **Step 1（基线观察 / RED）**：基于真实开发中 Agent 常见违规模式（如未看预览直接宣称 UI 完美并塞大量解释副标题、写带 `sleep` 或测 mock 的脆测试、改后端命令漏同步 `mockBackend`/`i18n`/远端 RPC），用独立只读压力场景验证无技能时的基线行为。
- [ ] **Step 2（GREEN）**：编写三套 SKILL.md，严格遵循 `writing-skills` 规范：YAML frontmatter 仅含 `name` 与触发条件型 `description`（不剧透流程步骤）；正文精炼，含判定表、核心流程、命令范例与常见借口反制表。
- [ ] **Step 3（带技能验证 & REFACTOR）**：在相同压力场景下附带对应技能验证合规性，修补发现的任何措辞漏洞或歧义。

---

### Task 5：全量终验与收尾核查

**实施步骤**：
- [ ] **Step 1**：运行全部校验命令并读取完整输出：
  - `node --test scripts/guardrails.test.mjs`
  - `node --test scripts/version.test.mjs`
  - `node scripts/version.mjs check`
  - `node scripts/guardrails.mjs`
  - `node scripts/guardrails.mjs --changed`
- [ ] **Step 2**：校验 `AGENTS.md`、`CLAUDE.md`、`docs/design/design-system.md`、`docs/engineering/*.md`、`.agents/skills/*/SKILL.md` 内全部相对文件链接真实存在（零断链）。
- [ ] **Step 3**：核查 `git status` 与 `git diff --stat`，确认未触碰 `builtins/`、`official-plugins/` 及业务源码，无残留临时文件；整理清晰交付摘要（含是否需要提交的说明，绝不自动 `git push`）。

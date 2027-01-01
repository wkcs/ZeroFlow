---
name: change-preflight
description: Use before committing changes, finishing a feature or bugfix branch, or handing off completed work in ZeroFlow to verify cross-surface parity, guardrails, honest reporting, and release gating (提交前自检、多面一致性核查、收口验收、变更自审).
---

# ZeroFlow 变更收口与多面一致性自检（`change-preflight`）

## 核心原则

**设计理念永远排在第一位；不违背核心第一性原理、不遗漏任一受影响切面、不跳过新鲜机械验证、不混杂无关改动、不隐瞒未测路径或代价，并严格衔接发版与 Git 红线。**

---

## 一、5 步收口自检流程

### 第 1 步：收敛 Diff 范围与工作区卫生
执行 `git status --short` 与 `git diff --stat`，逐项核对：
- 仅包含本次任务意图内的文件，剔除临时调试脚本、未跟踪截图、草稿日志与无关重构；
- 确认未误触 `builtins/`、`official-plugins/`（除非任务明确要求）及用户生产 `$ZF_HOME`；
- 确认未引入个人本机路径、真实凭据、Token 或私密主机名。

### 第 2 步：核对设计理念与多面一致性矩阵（按改动按需逐项勾选）

| 改动触发条件 | 必须同步核对项 |
| --- | --- |
| **所有架构 / 功能 / UI 改动（最高优先级）** | 核对根 `AGENTS.md` 第一章六条设计理念：未向 Core 倒灌领域硬编码或写死 Bot 角色、未用 Prompt 替代物理 Harness 锁、未新增 TCP/UDP 监听端口、未自建 LLM 客户端、未把 `.zeroflow/` 当可写真相源、界面外壳安静无 AI 味废话 |
| 新增/修改后端能力或协议字段 | Rust Service（`zf-workbench`）↔ Tauri `commands.rs` ↔ 远端 SSH/WSL RPC（`src-tauri/src/remote/`）↔ 前端 `api.ts` & `types.ts` ↔ 浏览器预览 `mockBackend.ts`（或 `mockBotBackend.ts`） |
| 修改 SQLite 表结构（`zf-store` / `zf-usage` / `zf-bot`） | 同步补齐既有 `ALTER TABLE ... ADD COLUMN` 幂等迁移 + 旧库升级单元测试（绝不只改 `CREATE TABLE`） |
| 新增/修改用户可见 UI 文案 | 同步更新 `apps/desktop/src/i18n/messages/zh-Hans.ts` 与 `en.ts`，且符合反话痨文案预算 |
| 展示运行时或模型名称 | 经 `apps/desktop/src/utils/runtimeDisplay.ts` 映射友好名，严禁裸露原始 ID |
| 新增 Enter 提交或快捷键 | 接入 `apps/desktop/src/utils/ime.ts`（`useImeCompositionGuard`）与 `apps/desktop/src/platform/shortcuts.ts`（`SHORTCUTS`） |
| 新增非测试 Rust 子进程拉起 | 同步用 `zf_vault::proc::hidden_command`，异步用 `zf_runtime_kit::proc::configure_isolated_command` 或 `CREATE_NO_WINDOW` |
| 拆分缩减了存量超长文件或清理历史基线项 | 运行 `node scripts/guardrails.mjs --update-baseline` 永久收紧存量棘轮 |

### 第 3 步：运行新鲜验证命令并核查完整输出

按实际改动切面组合执行（禁止沿用修改前的旧输出）：

```bash
# 必跑：静态工程护栏（增量 + 全仓）
node scripts/guardrails.mjs --changed
node scripts/guardrails.mjs

# 若改动前端 / 样式 / i18n
cd apps/desktop && npx tsc --noEmit && npm run build && bun test

# 若改动 Rust 后端 / 桌面宿主
cargo check -p zf-workbench -p zeroflow-desktop
cargo test -p <affected_crates>

# 若改动脚本或版本配置
node --test scripts/guardrails.test.mjs scripts/version.test.mjs
node scripts/version.mjs check
```

> 若本次触及桌面端视觉或交互，必须已按 [`.agents/skills/verify-desktop-ui/SKILL.md`](../verify-desktop-ui/SKILL.md) 完成实景走查。

### 第 4 步：判定提交拆分与是否触发发版

严格按以下分流执行：

- **面向终端用户的新功能、Bug 修复、性能优化或可见 UI/行为改动**：
  1. 先把全部业务改动按 Conventional Commits 提交为**独立的业务 commit**，确认 `git status --short` 洁净；
  2. **必须加载并执行 [`.agents/skills/version-release/SKILL.md`](../version-release/SKILL.md)**，通过 `node scripts/version.mjs release` 独立生成 `chore(release): vX.Y.Z` 提交与本地 Annotated Tag `vX.Y.Z`，严禁把业务改动与发版混在一个 commit，严禁手工改版本号或直接 `git tag`。
- **纯文档（`docs:`）、纯测试（`test:`）、仓库工程基建/技能/护栏、无用户感知内部重构或 WIP**：
  - 按 Conventional Commits 提交（或按用户要求保留工作区），**跳过发版**，不改版本号、不写 `CHANGELOG.md`、不打 Tag。
- **Git 推送红线**：无论哪种情况，未经用户明确指令，**严禁自动执行 `git push`**。

### 第 5 步：诚实、精炼的交付汇报（Don't Bury the Cost）

汇报必须包含四要素，禁止含糊套话：
1. **实际变更**：改了哪些模块与文件（附可点击链接）；
2. **新鲜验证证据**：实际跑过的命令、通过数与退出码；
3. **代价与未测路径**：若有引入的折中、依赖前置（如某平台/实机未测）或已知局限，直白说明；若无则不硬凑；
4. **后续动作**：若已本地提交/打 Tag，给出供用户确认后手动执行的 `git push` 命令。

---

## 二、常见借口反制

| 常见借口 | 事实与硬性要求 |
| --- | --- |
| “先在 Core 写死一个研发角色 / Bot 枚举 / 本地 HTTP 端口凑合上线” | **设计理念永远是第一位**：违背 Core 领域无关、提供能力不定义角色、零端口面或物理 Harness 锁的捷径会腐化整个底座，一律禁止。 |
| “远端 SSH RPC 和 `mockBackend` 下次再补，先提本地版本” | 遗留断层极易让远端窗口和浏览器预览直接崩溃；必须在同一次改动中对齐或给出明确受控错误处理。 |
| “把业务代码、版本号修改和 `git tag` 打包一次提交更快” | 违反 `version-release` 硬隔离规则，且手改版本号会漏掉 21+ 处锁步清单导致 CI `verify-version` 门禁失败。 |
| “只在 `CREATE TABLE` 加了新列，本地删库重跑没报错” | 老用户升级不会删库，打开即报 `no such column` 崩溃；必须补幂等 `ALTER TABLE` 迁移并用旧表测试验证。 |
| “顺手帮用户 `git push` 省一步操作” | 严禁未经用户明确指令自动推送；推 `v*` Tag 会立即触发三平台 CI 打包与草稿 Release。 |
| “只改动了一两行，不用再跑 `guardrails.mjs` 了” | `guardrails.mjs` 耗时不足 1 秒，能立刻抓出漏掉的英文键、硬编码色值、感叹号或 Windows 裸 `Command::new`。 |

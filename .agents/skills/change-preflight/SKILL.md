---
name: change-preflight
description: Use before committing changes, finishing a feature or bugfix branch, or handing off completed work in ZeroFlow to verify design principles, blast radius, cross-surface parity, guardrails, honest reporting, and release gating (提交前自检、爆炸半径实证、多面一致性核查、对抗审查与收口验收).
---

# ZeroFlow 变更收口、爆炸半径实证与多面自检（`change-preflight`）

## 核心原则

**设计理念永远排在第一位；安全靠真代码证明而非口头分析；审查只保留跑出来的真实发现；不遗漏任一受影响切面、不跳过新鲜验证、不隐瞒代价，并严格衔接发版与 Git 红线。**

---

## 一、5 步收口自检流程

### 第 1 步：收敛 Diff 范围与工作区卫生
执行 `git status --short` 与 `git diff --stat`，逐项核对：
- 仅包含本次任务意图内的文件，剔除临时调试脚本、草稿日志与无关重构；
- 确认未误触 `builtins/`、`official-plugins/`（除非任务明确要求）及用户生产 `$ZF_HOME`；
- 若新增了机械护栏规则，顺手删去文档中对应的重复文字说明。

### 第 2 步：设计理念、多面一致性与高危爆炸半径核查

#### A. 设计理念与多面一致性矩阵

| 改动触发条件 | 必须同步核对项 |
| --- | --- |
| **所有架构 / 功能 / UI 改动（最高优先级）** | 核对根 `AGENTS.md` 第一章六条设计理念：Core 领域无关、Bot 不写死角色、确定性归引擎、边界靠物理锁不靠 Prompt、零端口面、Bot 复用 BYOS Runtime、界面外壳安静无 AI 味废话 |
| 新增/修改后端能力或协议字段 | Rust Service（`zf-workbench`）↔ Tauri `commands.rs` ↔ 远端 SSH/WSL RPC（`src-tauri/src/remote/`）↔ 前端 `api.ts` & `types.ts` ↔ 浏览器预览 `mockBackend.ts`（或 `mockBotBackend.ts`） |
| 修改 SQLite 表结构（`zf-store` / `zf-usage` / `zf-bot`） | 同步补齐既有 `ALTER TABLE ... ADD COLUMN` 幂等迁移 + 旧库升级单元测试（绝不只改 `CREATE TABLE`） |
| 新增/修改用户可见 UI 文案 / 入口 | 同步 `zh-Hans.ts` 与 `en.ts`（符合反话痨预算）；新增 UI 入口同步维护 `verify-desktop-ui/references/features/` |
| 展示运行时或模型名称 | 经 `apps/desktop/src/utils/runtimeDisplay.ts` 映射友好名，严禁裸露原始 ID |
| 新增 Enter 提交或快捷键 | 接入 `apps/desktop/src/utils/ime.ts`（`useImeCompositionGuard`）与 `apps/desktop/src/platform/shortcuts.ts`（`SHORTCUTS`） |
| 新增非测试 Rust 子进程拉起 | 同步用 `zf_vault::proc::hidden_command`，异步用 `zf_runtime_kit::proc::configure_isolated_command` 或 `CREATE_NO_WINDOW` |
| 缩减了历史大文件或清理了基线项 | 运行 `node scripts/guardrails.mjs --update-baseline` 永久收紧存量棘轮 |

#### B. 高危改动爆炸半径实证（触及状态机 / 安全 Hook / 金库 / SQLite / 协议 / 远端 RPC / ZPF 边界时必做）
不要相信头头是道的文字推演——专门检查 **grep 扫不到的隐式边界**（JSON wire 字段、SQLite 老库列、跨语言字节契约、生命周期/卸载时序、事件顺序），提炼 **「本次改动之所以安全，核心依赖哪 1 个事实」**，并标明证明到的确信等级：
1. 口头说安全（**无效**）
2. 指到真实 `file:line`
3. 逐步推演证明坏路径不可达
4. **跑真实代码或测试验证（默认目标）**
5. 在运行中的应用里复现确认

#### C. 大改动对抗自审纪律（≥ 200 行或跨模块架构改动时）
- 做代码或设计审查时，**只保留用真实命令、测试或复现脚本跑出失败输出的缺陷**；丢弃未运行验证的臆测风险与纯风格偏好。
- 面对多方或自动化审查意见，主代理必须给出 **Lead Judgment**（`立即修复` / `记下延后` / `驳回并附证据`），绝不盲从噪音。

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

> 若本次触及桌面端视觉或交互，必须已按 [`.agents/skills/verify-desktop-ui/SKILL.md`](../verify-desktop-ui/SKILL.md) 完成对应 Feature Map 的实景走查。

### 第 4 步：判定提交拆分与是否触发发版

- **面向终端用户的新功能、Bug 修复、性能优化或可见 UI/行为改动**：
  1. 先提交为**独立的业务 commit**，确认 `git status --short` 洁净；
  2. **必须加载 [`.agents/skills/version-release/SKILL.md`](../version-release/SKILL.md)**，经 `node scripts/version.mjs release` 独立生成 `chore(release): vX.Y.Z` 与本地 Annotated Tag `vX.Y.Z`（禁混包提交、禁手改版本号与直接 `git tag`）。
- **纯文档（`docs:`）、纯测试（`test:`）、仓库工程基建/技能/护栏、无用户感知重构或 WIP**：提交本地 commit（或按要求保留），**跳过发版**。
- **Git 推送红线**：未经用户明确指令，**严禁自动执行 `git push`**。

### 第 5 步：诚实、精炼的交付汇报（Don't Bury the Cost）

汇报包含四要素，禁止含糊套话：
1. **实际变更**：改了哪些模块与文件（附可点击链接）；
2. **新鲜验证证据**：实际跑过的命令、通过数、退出码（高危改动注明核心安全事实与达到的确信等级）；
3. **代价与未测路径**：若有折中、环境前置或未测路径直白说明；若无则不硬凑；
4. **后续动作**：提供供用户确认后手动执行的 `git push` 命令。

---

## 二、常见借口反制

| 常见借口 | 事实与硬性要求 |
| --- | --- |
| “先在 Core 写死一个研发角色 / Bot 枚举 / 本地 HTTP 端口凑合上线” | **设计理念永远是第一位**：违背 Core 领域无关、提供能力不定义角色、零端口面或物理 Harness 锁的捷径会腐化底座，一律禁止。 |
| “我仔细读了代码，逻辑上不会影响其他模块，不用跑测试验证” | 文字分析读起来总是很合理；高危改动必须提炼核心安全事实并用真实代码/测试证明到第 4 级以上。 |
| “审查提出了 8 条‘理论上可能有风险’的建议，我全部照改一遍” | 未跑出实证的臆测风险与风格挑刺往往引入过度防御；仅采纳有实证或真会命中的缺陷，其余附理驳回。 |
| “远端 SSH RPC 和 `mockBackend` 下次再补，先提本地版本” | 遗留断层会让远端窗口和浏览器预览直接崩溃；必须在同一次改动中对齐或返回明确受控错误。 |
| “把业务代码、版本号和 `git tag` 打包一次提交更快” | 违反 `version-release` 硬隔离规则，手改版本号会漏掉 21+ 处锁步清单导致 CI 门禁失败。 |
| “顺手帮用户 `git push` 省一步操作” | 严禁未经明确指令自动推送；推 `v*` Tag 会立即触发三平台 CI 构建与草稿 Release。 |

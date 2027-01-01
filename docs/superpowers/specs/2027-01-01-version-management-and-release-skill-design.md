# ZeroFlow 版本号管理机制与发版配套 Skill 设计规范

- **日期**：2027-01-01
- **状态**：待审阅
- **目标**：为 ZeroFlow 建立统一、跨平台、低误差的全仓版本号管理机制，配套项目级 AI 发版 Skill 与 `AGENTS.md` 自动触发红线，并与 `.github/workflows/release.yml` 形成发布校验与 Release 说明自动填充闭环。

---

## 一、背景与问题定义

当前 ZeroFlow 仓库在版本号与发版管理方面存在以下缺口：

1. **版本声明分散且无同步校验**：版本号 `0.1.0` 分散在根 `Cargo.toml`、`Cargo.lock`、`apps/desktop/src-tauri/tauri.conf.json`、`apps/desktop/package.json`、`packages/zeroflow-plugin-sdk/package.json`、17 个随仓内建插件的 `plugins/*/zpf.toml`，以及前端组件 `apps/desktop/src/components/AboutModal.tsx` 的硬编码兜底常量中。任一文件遗漏更新都会导致桌面端「关于」页面、`zf --version`、安装包文件名与内建插件清单版本分裂。
2. **缺少变更日志与基线 Tag**：仓库尚未建立 `CHANGELOG.md`，也未打过 Git Tag，无法追溯各版本改动内容。
3. **AI 交付缺少标准化发版闭环**：现有 `.github/workflows/release.yml` 已支持监听 `v*` Tag 自动构建三平台安装包并发布草稿 Release，但缺少 Tag 与仓库清单的一致性门禁，也缺少由 AI 在每次完整功能/修复交付收尾时自动更新版本号、提炼中文变更点并打本地 Annotated Tag 的工程规则与配套 Skill。

---

## 二、设计目标与原则

1. **职责边界清晰**：AI 负责**语义判断**（是否需要发版、判定 SemVer 级别、提炼面向用户的中文变更点），确定性脚本 `scripts/version.mjs` 负责**机械执行**（多清单原子同步、一致性校验、写入 `CHANGELOG.md`、生成发布提交与 Annotated Tag）。
2. **单一真相源与全仓锁步**：以根 `Cargo.toml` 的 `[workspace.package].version` 作为唯一真相源，动态覆盖全部随仓插件清单，同时严格隔离独立版本化的官方工作流包（`official-plugins/*/zfw.toml`）。
3. **跨平台零外部依赖**：脚本采用 Node.js ESM（复用项目已有的 `scripts/build-plugins.mjs` 与 `scripts/package/package.mjs` 风格），仅依赖 Node 内置模块与系统 `git`，在 macOS / Windows / Linux 均可直接离线运行。
4. **安全与可追溯**：业务代码提交与发布提交分离；发版前强校验工作区洁净与清单一致性；绝不自动执行 `git push`；严禁 AI 在 `0.x` 阶段擅自升级到 `1.0.0`。

---

## 三、版本体系与单一真相源

### 3.1 受控版本文件清单

所有 ZeroFlow 主版本号受控文件必须与根 `Cargo.toml` 保持严格一致：

| 类别 | 文件路径 | 更新字段 / 定位规则 |
| --- | --- | --- |
| 真相源（Workspace） | `Cargo.toml` | 仅 `[workspace.package]` 区块内的 `version = "X.Y.Z"`（联动全部 `version.workspace = true` 的 12 个 `crates/*`、`apps/desktop/src-tauri` 与 17 个 `plugins/*`） |
| Cargo 锁文件 | `Cargo.lock` | 根据根 `Cargo.toml` 的 `[workspace].members` 解析出本地成员包名集合，仅更新无 `source =` 字段且 `name` 命中集合的 `[[package]]` 块的 `version = "X.Y.Z"`（离线同步，不触发远程依赖更新） |
| Tauri 应用配置 | `apps/desktop/src-tauri/tauri.conf.json` | 顶层 `"version"` |
| 桌面前端包 | `apps/desktop/package.json` | 顶层 `"version"` |
| 插件 JS/TS SDK | `packages/zeroflow-plugin-sdk/package.json` | 顶层 `"version"` |
| 随仓内建插件清单 | `plugins/*/zpf.toml`（动态扫描） | 动态遍历 `plugins/` 一级子目录中所有包含 `zpf.toml` 的插件，仅更新 `[plugin]` 区块内的 `version = "X.Y.Z"` |

### 3.2 源码硬编码消除

- 在 `apps/desktop/vite.config.ts` 中读取 `apps/desktop/package.json` 的 `version`，通过 Vite `define` 注入构建期常量 `__ZF_APP_VERSION__`。
- 在 `apps/desktop/src/vite-env.d.ts` 中补充 `declare const __ZF_APP_VERSION__: string;` 类型声明。
- 在 `apps/desktop/src/components/AboutModal.tsx` 中将 `const FALLBACK_VERSION = "0.1.0";` 替换为 `const FALLBACK_VERSION = __ZF_APP_VERSION__;`。桌面运行时依然优先读取 Tauri `getVersion()`，浏览器预览与异常兜底时自动与 `package.json` 保持同步。

### 3.3 明确排除范围

以下文件或字面量**不纳入** ZeroFlow 主版本锁步同步：

- `official-plugins/*/zfw.toml`：官方 `.zfw` 工作流插件包拥有独立演进周期（如 `superpowers@7.0.0`、`research-synthesis@1.0.0`），不跟随本体版本覆盖。
- 单元测试夹具、Mock 后端示例数据、UI 表单占位值及 `zf plugin init` 脚手架生成模板中的 `"0.1.0"`。
- `Cargo.toml` 中 `[workspace.dependencies]` 及各子包依赖声明中的第三方 crate 版本号。

### 3.4 SemVer 2.0.0 判定与触发规则

版本号遵循 SemVer 2.0.0：`MAJOR.MINOR.PATCH`（兼容预发布后缀如 `0.2.0-rc.1`，与 `scripts/package/package.mjs` 正则保持一致）。

#### 触发时机（面向用户的交付即发版）

- **自动触发发版**：完成一项面向用户的新功能、Bug 修复、性能优化、行为调整或显著 UI 改动并准备收尾提交时触发。一个用户需求（即使拆分为多个业务 commit）只在最终收尾节点执行一次发版，不在开发中间态反复打 Tag。
- **跳过发版**：纯文档修改（`docs:`）、纯测试补充（`test:`）、无用户可见变化的内部代码重构或格式化（`refactor:` / `style:`）、尚未完成的 WIP 中间提交。

#### `0.x.y` 阶段递增规则

| 递增级别 | 示例 | 适用场景 |
| --- | --- | --- |
| `patch` | `0.1.0 -> 0.1.1` | Bug 修复（`fix`）、性能优化（`perf`）、小幅样式/交互打磨、构建/打包脚本修复、依赖安全更新 |
| `minor` | `0.1.0 -> 0.2.0` | 面向用户的新功能（`feat`）、显著 UI/工作流能力升级、或 `0.x` 阶段的不兼容配置/协议变更（需在变更日志标注「破坏性变更」） |
| `major` | `0.x.y -> 1.0.0` | **仅在用户明确要求发布正式大版本时执行**；`0.x` 阶段 AI 禁止自行升级至 `1.0.0`。进入 `>= 1.0.0` 后，破坏性变更对应 `major` |
| 预发布 | `0.2.0-rc.1` | 仅当用户明确要求发布 `alpha`/`beta`/`rc` 候选版本时通过 `--version` 指定 |

### 3.5 提交分离与本地 Tag 规范

- **业务提交与发布提交严格分离**：
  1. AI 先完成功能/修复的构建与测试验收，并将业务代码按 Conventional Commits 规范提交（如 `feat(ui): ...`、`fix(engine): ...`），确保工作区无未提交修改与未跟踪临时文件；
  2. 再由 `scripts/version.mjs release` 生成独立的发布提交 `chore(release): vX.Y.Z`（仅包含受控版本号文件与 `CHANGELOG.md` 变更）；
  3. 在该发布提交上创建本地 Annotated Tag `vX.Y.Z`，Tag 附注正文首行为 `ZeroFlow vX.Y.Z`，空一行后附上该版本在 `CHANGELOG.md` 中的中文变更要点。
- **严禁自动推送**：遵循 `AGENTS.md` Git 约定，脚本与 Skill 绝不执行 `git push`，仅在收尾输出清晰的手动推送命令（如 `git push origin <branch> && git push origin vX.Y.Z`）。

---

## 四、`CHANGELOG.md` 规范

根目录新增 `CHANGELOG.md`，遵循 Keep a Changelog 1.1.0 中文格式：

```markdown
# 变更日志

本文件记录 ZeroFlow 的全部重要版本变更，格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。

## [Unreleased]

## [0.1.0] - 2027-01-01

### 新增
- **模块名称**：面向用户的简洁中文变更描述

[Unreleased]: https://github.com/wkcs/ZeroFlow/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/wkcs/ZeroFlow/releases/tag/v0.1.0
```

关键约定：
- 顶层始终保留 `## [Unreleased]` 区块；
- 标准中文分类小节按固定优先级排列（仅保留本次非空小节）：`破坏性变更`、`新增`、`变更`、`修复`、`优化`、`移除`、`安全`；
- 变更条目面向最终用户与开发者书写（推荐 `- **模块/能力**：做了什么变化`），禁止直接粘贴零散 commit hash 列表；
- 底部 Compare / Release 链接由 `scripts/version.mjs` 自动维护：首个版本指向 `releases/tag/v0.1.0`，后续版本指向 `compare/v<prev>...v<next>`，`[Unreleased]` 始终指向 `compare/v<latest>...HEAD`。

---

## 五、确定性版本管理脚本设计（`scripts/version.mjs`）

### 5.1 模块与导出结构

`scripts/version.mjs` 使用纯 Node.js ESM，既可作为 CLI 直接运行，也导出核心纯函数（如 `parseSemver`、`compareSemver`、`bumpSemver`、`discoverManagedFiles`、`syncVersionFiles`、`checkConsistency`、`updateChangelog`、`extractReleaseNotes`、`runRelease`）以支持 `scripts/version.test.mjs` 对临时仿真仓库做端到端测试（通过 `repoRoot` 参数注入隔离真实仓库）。

### 5.2 子命令与参数设计

| 子命令 | 用法 | 职责与行为 |
| --- | --- | --- |
| `status` | `node scripts/version.mjs status [--json]` | 输出真相源版本号、所有受控文件逐项版本与一致性状态、最新 `v*` Tag、自上次 Tag 至今的提交摘要、工作区是否洁净及推荐的下一步操作。 |
| `check` | `node scripts/version.mjs check [--tag vX.Y.Z] [--strict-changelog]` | 校验所有受控清单文件（含 `Cargo.lock` 与动态扫描的 `plugins/*/zpf.toml`）版本完全一致；若传入 `--tag`，核对去 `v` 后的版本与真相源一致；若传入 `--strict-changelog`，核对 `CHANGELOG.md` 中存在该版本节且正文非空。任一失败输出详细差异并以非零退出码终止。 |
| `bump` | `node scripts/version.mjs bump <patch\|minor\|major\|X.Y.Z> [--dry-run]` | 仅执行受控清单文件版本同步（不改 `CHANGELOG.md`、不提交、不打 Tag）。支持 `--dry-run` 预览变更清单。 |
| `notes` | `node scripts/version.mjs notes <X.Y.Z>` | 从 `CHANGELOG.md` 精确提取 `## [X.Y.Z]` 到下一个 `## [`（或底部链接定义）之间的正文并输出至 stdout；未找到或正文为空时非零退出。 |
| `release` | `node scripts/version.mjs release (--bump <patch\|minor\|major> \| --version <X.Y.Z>) (--notes-stdin \| --notes-file <path> \| --from-unreleased) [--init-baseline] [--date YYYY-MM-DD] [--dry-run]` | 一站式执行完整发版闭环（见 5.3）。 |

### 5.3 `release` 执行流水线与防错护栏

1. **前置校验（任何修改写入磁盘前全部完成）**：
   - 校验目标版本合法性（SemVer 2.0.0）；
   - 校验版本号单调递增：默认要求 `target > current`；仅当传入 `--init-baseline` 且仓库尚无任何 `v*` Tag 时允许 `target === current`（用于首个 `v0.1.0` 基线初始化）；
   - 校验 `0.x -> 1.0.0` 防护：使用 `--bump major` 且当前主版本为 `0` 时，除非额外显式传入 `--allow-major-from-zero`（或由 `--version 1.0.0` 明确指定），否则拒绝并提示需经用户明确确认；
   - 校验变更点来源三选一（`--notes-stdin` / `--notes-file` / `--from-unreleased`）且非空、格式合法（包含有效条目，至少含一条 `- ` 列表项；如未含 `### ` 分组标题则校验失败并提示规范分类）；
   - 校验 Git 环境：当前处于有效分支（非 detached HEAD）、工作区与暂存区完全洁净（`git status --porcelain` 为空）、本地不存在同名 Tag `vX.Y.Z`；
   - 校验现有受控清单一致（防止在已有漂移的脏状态上继续叠加）。
2. **模拟模式（`--dry-run`）**：打印目标版本号、将要修改的文件列表、即将插入的 `CHANGELOG.md` 片段与 Git commit/tag 计划后直接退出，不写入任何文件。
3. **原子落盘与自检**：
   - 批量同步全部受控清单文件（`--init-baseline` 时若清单已是目标版本则自动无多余修改）；
   - 更新 `CHANGELOG.md`（若 `CHANGELOG.md` 尚不存在，自动以第四章标准模板初始化后再插入目标版本章节；若使用 `--from-unreleased`，消费并清空 `## [Unreleased]` 下内容）；
   - 自动调用 `checkConsistency({ expectedTag: 'vX.Y.Z', strictChangelog: true })` 复核。若任一步骤异常，明确报错并提示使用 `git checkout -- .` 恢复。
4. **提交与打本地 Annotated Tag**：
   - 仅将本次受控变更文件（含 `CHANGELOG.md`）`git add` 并提交为 `chore(release): vX.Y.Z`；
   - 使用 `git tag -a vX.Y.Z -F -`（通过 stdin 传入附注内容，彻底避免多行中文与引号转义问题）创建本地 Annotated Tag；
   - 输出新版本号、Tag 名称、变更摘要及手动推送指引命令。

### 5.4 文件解析与写入精确性保障

- **TOML 区块隔离修改**：针对 `Cargo.toml`（限定 `[workspace.package]` 区块）与 `plugins/*/zpf.toml`（限定 `[plugin]` 区块），采用逐行状态机解析当前所在 `[section]`，仅替换目标区块内顶层 `version = "..."` 行的双引号值，保留原文件全部注释、空行、换行符风格与字段顺序。
- **`Cargo.lock` 本地包精准更新**：读取根 `Cargo.toml` 的 `[workspace].members`，读取各成员 `Cargo.toml` 中 `[package]` 的 `name`，构建 `Set<string>`；按 `[[package]]` 分块扫描 `Cargo.lock`，仅对「`name` 命中集合且块内不包含 `source =`」的段落替换 `version = "..."`，零改动其余第三方包与注释结构。
- **JSON 最小化替换**：针对 `tauri.conf.json` 与 `package.json`，在确保 JSON 语法合法的同时保持原有 2 空格缩进与末尾换行。

---

## 六、配套 Skill 与 `AGENTS.md` 规范设计

### 6.1 Skill 目录定位与文件结构

- **路径**：`.agents/skills/version-release/`
  - 遵循 Antigravity / Codex / Pi / OpenCode 的项目级标准自动发现路径；
  - 不使用符号链接，保障 Windows 跨平台协作零问题；
  - 与 ZeroFlow 产品内部运行时技能目录 `builtins/skills/` 清晰分离，互不干扰。
- **目录内容**：
  ```text
  .agents/skills/version-release/
  ├── SKILL.md
  └── references/
      └── changelog-and-semver.md
  ```

### 6.2 `SKILL.md` 核心内容规划

- **Frontmatter**：`name: version-release`，`description` 覆盖触发时机（完成功能/修复交付准备收尾提交、显式要求发版/升级版本号、更新 `CHANGELOG.md`、打版本 Tag、校验全仓版本号一致性）。
- **正文结构（严格控制在精炼篇幅内，细节下沉至 `references/changelog-and-semver.md`）**：
  1. **发版判定门禁**：「必须发版」vs「跳过发版」对照表，强调单次需求只在最终收尾打一个版本。
  2. **6 步标准发版工作流**：
     - 第 1 步：完成业务验证并将业务代码提交为独立的 Conventional Commit，确认工作区洁净；
     - 第 2 步：运行 `node scripts/version.mjs status` 查看当前版本、最新 Tag 与待发布提交；
     - 第 3 步：判定 `patch` / `minor`（`0.x -> 1.0.0` 必须先征求用户同意），结合真实 diff 提炼中文变更点；
     - 第 4 步：执行 `node scripts/version.mjs release --bump <level> --notes-stdin` 完成全仓同步、写 `CHANGELOG.md`、提交 `chore(release): vX.Y.Z` 并打本地 Annotated Tag `vX.Y.Z`；
     - 第 5 步：执行 `node scripts/version.mjs check --tag vX.Y.Z --strict-changelog` 与 `git log -n 2 --decorate` 复核；
     - 第 6 步：向用户汇报新版本号、变更点与手动推送指引命令。
  3. **红线与禁令**：严禁手工逐个改版本文件、严禁跳过 `scripts/version.mjs` 直接 `git tag`、严禁 `git tag -f` 覆盖已有 Tag、严禁自动 `git push`、严禁擅自升至 `1.0.0`。
  4. **延伸参考链接**：指向 `references/changelog-and-semver.md`（SemVer 判定样例、预发布版本处理、变更日志正反例、多分支/Worktree 注意事项）。

### 6.3 `AGENTS.md` 与 `docs/packaging.md` 同步更新

- **`AGENTS.md` 第一章「工程红线」**新增「**版本管理与自动发版红线**」：
  - 声明版本号唯一真相源为根 `Cargo.toml` `[workspace.package].version`，统一由 `node scripts/version.mjs` 维护与校验，禁止手工零散修改单文件版本。
  - 规定每次完成面向用户的新功能、Bug 修复、性能优化或可见 UI/行为改动并收尾提交时，AI 必须触发 `.agents/skills/version-release/SKILL.md` 走完「业务提交 → 升版并写 `CHANGELOG.md` → `chore(release)` 提交 → 本地 Annotated Tag」闭环；纯文档/测试/内部无感知重构跳过；严禁自动 `git push`。
- **`docs/packaging.md` 第五章「触发方式」**补充通过 `version-release` Skill / `node scripts/version.mjs release` 统一发版并推送 Tag 的规范指引，并说明 CI 会强制校验 Tag 与清单及 `CHANGELOG.md` 一致性。

---

## 七、CI 发布流水线联动（`.github/workflows/release.yml`）

对现有 `.github/workflows/release.yml` 做两处增量增强，保持手动 `workflow_dispatch` 试构建完全向后兼容：

1. **新增前置 `verify-version` Job（在 `build-installers` 之前运行）**：
   - 当触发事件为 `refs/tags/v*` 时：检出代码，执行 `node scripts/version.mjs check --tag "$GITHUB_REF_NAME" --strict-changelog`。若 Tag 与任意受控清单文件版本不一致或 `CHANGELOG.md` 缺少该版本说明，立即失败并阻断四平台矩阵构建。
   - 当触发事件为 `workflow_dispatch` 且未指定覆盖版本时：执行 `node scripts/version.mjs check` 校验全仓清单内部一致。
   - `build-installers` 添加 `needs: verify-version`。
2. **`publish-release` 自动填充 `CHANGELOG.md` 中文 Release 正文**：
   - 在 `publish-release` 中添加 `actions/checkout@v4`（默认浅克隆即可，仅读取 `scripts/version.mjs` 与 `CHANGELOG.md`）；
   - 解析目标发布版本 `VERSION` 后，尝试运行 `node scripts/version.mjs notes "$VERSION" > release-notes.md`；
   - 若成功提取（所有 `v*` Tag 发布必然命中，因为已通过 `verify-version` 门禁），将 `body_path: release-notes.md` 传给 `softprops/action-gh-release@v2` 且 `generate_release_notes: false`；
   - 若为手动 `workflow_dispatch` 临时指定了尚未写入 `CHANGELOG.md` 的测试版本号，则回退为 `generate_release_notes: true`，保证手动试构建零破坏。

---

## 八、测试与本次首个基线闭环验收方案

### 8.1 自动化测试（`scripts/version.test.mjs`）

基于 Node.js 内置 `node:test` 与 `node:assert/strict`，在临时目录中构造独立隔离的微型仿真仓库（含根 `Cargo.toml`、`Cargo.lock`、`apps/desktop/src-tauri/tauri.conf.json`、`apps/desktop/package.json`、`packages/zeroflow-plugin-sdk/package.json`、多个 `plugins/*/zpf.toml`、独立 `official-plugins/*/zfw.toml`、`CHANGELOG.md` 及真实本地 `git init` 仓库），覆盖以下场景：

1. SemVer 解析、比较、递增（`patch`/`minor`/`major`/预发布）及非法格式拦截；
2. `bump` 与 `check`：验证全部受控文件精确同步、动态新加的 `plugins/zf-demo/zpf.toml` 自动纳入、`[workspace.dependencies]` 与 `official-plugins/*/zfw.toml` 毫发无损、`Cargo.lock` 仅改本地成员包；
3. 漂移检出：任一清单文件（含 `Cargo.lock` 与单个 `zpf.toml`）版本不一致或 `--tag` 不匹配时 `check` 准确报错并返回非零；
4. `CHANGELOG.md` 写入与 `notes` 提取：验证首版基线链接、后续版本 Compare 链接、`--from-unreleased` 消费清空、缺章节报错；
5. `release` 全流程：验证 `--init-baseline`、`--notes-stdin`、`--notes-file`、`--dry-run`、脏工作区拦截、`0.x -> 1.0.0` 防护拦截、重名 Tag 拦截、生成的 `chore(release): vX.Y.Z` 仅包含受控文件及 Annotated Tag 内容正确。

### 8.2 全仓验收与首个基线闭环

1. 运行 `node --test scripts/version.test.mjs`（全部通过）；
2. 运行前端类型检查与构建：`cd apps/desktop && npx tsc --noEmit && npm run build`（验证 `__ZF_APP_VERSION__` 注入与 `AboutModal.tsx` 零报错）；
3. 运行 Rust 侧校验：`cargo check -p zeroflow-desktop`（确认 `Cargo.toml` / `Cargo.lock` 状态无误）；
4. 提交本次版本管理机制、Skill、CI 与测试的业务改动 commit；
5. 使用落地后的新机制本身执行基线发布：
   ```bash
   node scripts/version.mjs release --version 0.1.0 --init-baseline --notes-stdin
   ```
   初始化根目录 `CHANGELOG.md` 的 `[0.1.0]` 基线版本章节，生成 `chore(release): v0.1.0` 提交与本地 Annotated Tag `v0.1.0`；
6. 最终运行 `node scripts/version.mjs check --tag v0.1.0 --strict-changelog`、`git tag -n99 v0.1.0` 与 `git status` 确认闭环干净无残留，且未执行任何 `git push`。

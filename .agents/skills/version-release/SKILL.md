---
name: version-release
description: Use when finishing any user-facing feature, bugfix, performance improvement, or UI/behavior change in ZeroFlow before final handoff, or when asked to bump version, update CHANGELOG, tag a release, or check version drift (发版、更新版本号、记录变更点、打 tag、版本一致性校验).
---

# ZeroFlow 版本管理与自动发版（version-release）

## 核心原则

职责严格分离：**AI 只做语义决策**（判断是否需发版、定 SemVer 级别、撰写面向用户的中文变更点），**所有文件修改、一致性校验、写入 `CHANGELOG.md`、发布提交与打 Tag 必须统一通过 `node scripts/version.mjs` 执行**。

全仓版本号单一真相源为根 `Cargo.toml` 的 `[workspace.package].version`，由 `scripts/version.mjs` 自动同步 21+ 项受控文件（`Cargo.toml`、`Cargo.lock` 本地 workspace 包、`tauri.conf.json`、`apps/desktop/package.json`、`packages/zeroflow-plugin-sdk/package.json` 及动态扫描的 `plugins/*/zpf.toml`）。`official-plugins/*/zfw.toml` 独立版本化，严禁与主版本号锁步。

---

## 一、先判定：本次是否需要发版

| 场景 | 是否发版 | 处理方式 |
| --- | --- | --- |
| 新增功能（`feat`）、面向用户的 UI/交互升级、配置或协议变更 | **必须发版** | `0.x` 阶段选 `minor`（破坏性变更同样升 `minor` 并在日志标明「破坏性变更」） |
| Bug 修复（`fix`）、性能优化（`perf`）、小幅样式打磨、打包/构建修复、安全修复 | **必须发版** | 选 `patch` |
| 升级至 `1.0.0` 及以上大版本（`major`） | **必须先获用户明确指令** | 未经用户明确同意，严禁在 `0.x` 阶段升至 `1.0.0` |
| 纯文档（`docs`）、纯测试（`test`）、无用户可见变化的内部重构/格式化（`refactor`/`style`）、开发中的 WIP 中间提交 | **跳过发版** | 正常提交业务/文档 commit，不改版本号、不写 `CHANGELOG.md`、不打 Tag |

> 单次用户需求即使拆分为多个业务 commit，也只在最终验证通过后的收尾节点统一发一次版，不在中间步骤反复打 Tag。

---

## 二、6 步标准发版工作流

### 第 1 步：完成业务验证并提交独立的业务 commit
- 按项目规范跑完对应验证（前端 `cd apps/desktop && npx tsc --noEmit && npm run build`、Rust `cargo check` / `cargo test`、脚本测试等）。
- 将所有业务代码与独立插件资产（如 `official-plugins/*/zfw.toml` 的独立版本升级）按 Conventional Commits 规范提交为独立业务 commit（例如 `feat(ui): ...`、`fix(engine): ...`）。
- 确认 `git status --short` 输出为空（工作区完全洁净）。

### 第 2 步：查询当前版本状态与待发布提交
```bash
node scripts/version.mjs status
```
核对当前真相源版本号、一致性状态、最新 `v*` Tag 以及自上次 Tag 至今的提交列表。

### 第 3 步：确定 SemVer 级别并撰写面向用户的中文变更点
- 依据上述判定表确定 `patch` 或 `minor`（特殊场景如预发布版本或 `1.0.0` 详见 [references/changelog-and-semver.md](references/changelog-and-semver.md)）。
- 结合真实 diff 与提交记录，使用**标准中文分类小节**撰稿（仅允许：`破坏性变更` / `新增` / `变更` / `修复` / `优化` / `移除` / `安全`，按需只保留非空小节）：
  ```markdown
  ### 修复
  - **桌面端**：修复窗口最小化恢复后侧栏状态不同步的问题。
  ```
- **撰稿要求**：面向用户/开发者说明「什么模块有什么变化」；严禁使用英文分类标题（如 `### Fixed`、`### Breaking Changes`）、严禁贴裸 commit hash、严禁只写内部源文件路径（如 `apps/desktop/src/App.tsx`）。

### 第 4 步：通过统一脚本执行发版（禁止手工改文件与直接 `git tag`）
建议先 `--dry-run` 预演核对，再正式执行（使用 `--notes-stdin` 零临时文件，避免污染工作区）：
```bash
node scripts/version.mjs release --bump patch --notes-stdin <<'EOF'
### 修复
- **模块名**：面向用户的简洁中文变更说明。
EOF
```
- `minor` 升级把 `--bump patch` 替换为 `--bump minor`；
- 显式指定预发布版本或用户批准的大版本使用 `--version 0.2.0-rc.1` / `--version 1.0.0`；
- 若此前已将条目暂存在 `CHANGELOG.md` 的 `## [Unreleased]` 区块，可用 `--from-unreleased` 替代 `--notes-stdin`。

脚本会自动原子完成：预检工作区与清单一致性 → 同步全部受控清单与 `Cargo.lock` → 写入 `CHANGELOG.md` 并维护底部 Compare 链接 → 写后复核 → 创建独立提交 `chore(release): vX.Y.Z` → 创建带完整中文变更附注的本地 Annotated Tag `vX.Y.Z`。

### 第 5 步：终检复核
```bash
node scripts/version.mjs check --tag vX.Y.Z --strict-changelog
git log -n 2 --oneline --decorate
git tag -n20 vX.Y.Z
```
确认退出码为 `0`、`chore(release): vX.Y.Z` 独立于业务 commit 且本地 Annotated Tag 附注完整。

### 第 6 步：向用户汇报并交付手动推送命令
清晰汇报新版本号、本次记录的中文变更点，以及供用户确认后手动执行的推送命令：
```bash
git push origin <当前分支名> && git push origin vX.Y.Z
```
**严禁自动执行 `git push`**（推送 `v*` Tag 会立即触发 `.github/workflows/release.yml` 三平台构建与草稿 Release）。

---

## 三、红线禁令与常见借口反制

| 常见借口 / 念头 | 事实与硬性要求 |
| --- | --- |
| “时间紧，我手工改 `Cargo.toml` 和 `tauri.conf.json` 更快” | 全仓有 21+ 个受控清单（含 16 个动态扫描 `plugins/*/zpf.toml`、`plugin-sdk` 与 `Cargo.lock` 本地包），漏改任一文件都会导致安装包/CLI/插件版本分裂并在 CI `verify-version` 门禁直接失败。**必须走 `node scripts/version.mjs release`**。 |
| “顺手把业务代码和版本号、CHANGELOG 放同一个 commit” | 业务提交与 `chore(release): vX.Y.Z` 必须严格分离；`scripts/version.mjs release` 也会强制拦截脏工作区。 |
| “`CHANGELOG.md` 写英文 `### Fixed` / `### Breaking Changes` 通用” | 本仓库统一使用中文 Keep a Changelog 规范，脚本与 CI 只接受 7 个标准中文分类标题。 |
| “先 `git tag -a v0.1.1 -m 'Release'` 凑合一下” | 禁止绕过脚本手工打 Tag，更严禁 `git tag -f` 覆盖已有 Tag；必须由脚本写入完整中文变更附注。 |
| “这是不兼容配置改动，所以从 `0.1.4` 升到 `1.0.0`” | `0.x` 开发阶段的破坏性变更应升 `minor`（`0.2.0`）并在 `### 破坏性变更` 写明迁移说明；**未经用户明确指示严禁升至 `1.0.0`**。 |
| “`official-plugins/superpowers/zfw.toml` 也顺便同步成主版本号” | `official-plugins/*.zfw` 拥有独立版本体系（如 `7.0.0`），严禁覆盖为宿主主版本；如需升级，应按其自身 SemVer 在业务 commit 中独立递增。 |
| “顺便帮用户 `git push` 省一步” | 违反 `AGENTS.md` Git 红线且会误触三平台 CI 构建，**严禁自动 `git push`**。 |

---

## 延伸参考

遇到以下场景时，按需阅读 [references/changelog-and-semver.md](references/changelog-and-semver.md)：
- `0.x` 与 `>= 1.0.0` 完整 SemVer 判定矩阵与边界案例
- 变更日志条目正反面撰稿范例
- 预发布版本（`rc` / `beta`）、`--from-unreleased`、首次基线 `--init-baseline` 与 Worktree/特性分支发版说明

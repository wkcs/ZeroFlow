# ZeroFlow 版本号管理机制与发版配套 Skill 实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 ZeroFlow 建立以根 `Cargo.toml` 为单一真相源的全仓版本号管理机制（`scripts/version.mjs` + 单元测试）、消除前端硬编码版本、接入 CI 防漂移校验与自动 Release 说明、交付经压力测试验证的项目级发版 Skill（`.agents/skills/version-release/`）与 `AGENTS.md` 自动触发红线，并用新机制完成首个 `v0.1.0` 基线闭环。

**Architecture:** 将「语义决策（是否发版、SemVer 级别、中文变更摘要）」收敛到项目级 Skill 与 `AGENTS.md` 规则，将「多清单原子同步、离线 `Cargo.lock` 更新、`CHANGELOG.md` 维护、一致性检查、发布提交与 Annotated Tag 生成」收敛到零外部依赖的 Node.js ESM 脚本 `scripts/version.mjs`（通过 `repoRoot` 参数注入实现隔离测试），并由 `.github/workflows/release.yml` 复用同一脚本完成 CI 前置校验与 Release 说明提取。

**Tech Stack:** Node.js 22 ESM（内置 `fs` / `path` / `child_process` / `node:test` / `node:assert/strict`）、Vite 6 + React 19 + TypeScript 5.8、Rust / Cargo Workspace、GitHub Actions。

## Global Constraints

- 所有对话、文档、新增/修改的代码注释统一使用中文。
- 唯一真相源为根 `Cargo.toml` 的 `[workspace.package].version`；受控锁步范围包含：`Cargo.toml`、`Cargo.lock`（仅本地 workspace 成员包）、`apps/desktop/src-tauri/tauri.conf.json`、`apps/desktop/package.json`、`packages/zeroflow-plugin-sdk/package.json` 与动态扫描的 `plugins/*/zpf.toml`。
- 严禁修改 `official-plugins/*/zfw.toml`、`Cargo.toml` 中 `[workspace.dependencies]` 版本以及测试夹具/脚手架模板中的 `"0.1.0"`。
- `scripts/version.mjs` 必须跨平台（macOS / Windows / Linux）、零第三方 npm 依赖、离线运行；禁止在 Windows 上产生符号链接依赖。
- 业务提交与发布提交 `chore(release): vX.Y.Z` 严格分离；严禁自动执行 `git push`；`0.x` 阶段未经明确确认禁止升至 `1.0.0`。
- 前端改动必须通过 `cd apps/desktop && npx tsc --noEmit && npm run build`，Rust 校验通过 `cargo check -p zeroflow-desktop`。

---

## 文件职责映射

| 文件 | 操作 | 职责 |
| --- | --- | --- |
| `scripts/version.mjs` | Create | 版本号管理核心模块与 CLI（`status` / `check` / `bump` / `notes` / `release`） |
| `scripts/version.test.mjs` | Create | 基于 `node:test` 的全套离线单元与端到端仿真仓库测试 |
| `apps/desktop/vite.config.ts` | Modify | 构建期读取 `apps/desktop/package.json` 版本号注入 `__ZF_APP_VERSION__` |
| `apps/desktop/src/vite-env.d.ts` | Modify | 声明全局构建常量 `__ZF_APP_VERSION__` 类型 |
| `apps/desktop/src/components/AboutModal.tsx` | Modify | 用 `__ZF_APP_VERSION__` 替换硬编码 `"0.1.0"` |
| `.github/workflows/release.yml` | Modify | 新增前置 `verify-version` 门禁 Job，并从 `CHANGELOG.md` 提取 Release 正文 |
| `.agents/skills/version-release/SKILL.md` | Create | 项目级 AI 发版配套 Skill（经 RED-GREEN-REFACTOR 压力测试验证） |
| `.agents/skills/version-release/references/changelog-and-semver.md` | Create | SemVer 0.x/1.x 判定细则、变更日志范例与边界处理参考 |
| `AGENTS.md` | Modify | 第一章工程红线补充「版本管理与自动发版红线」 |
| `docs/packaging.md` | Modify | 第五章同步更新统一发版流程与 CI 版本一致性门禁说明 |
| `CHANGELOG.md` | Create（Task 6 通过脚本生成） | Keep a Changelog 1.1.0 中文变更日志与 `v0.1.0` 基线记录 |

---

### Task 1: SemVer 工具、受控文件发现与多清单精准同步/校验

**Files:**
- Create: `scripts/version.mjs`
- Create: `scripts/version.test.mjs`

**Interfaces:**
- Consumes: Node.js 内置 `node:fs`、`node:path`、`node:test`、`node:assert/strict`
- Produces（供 Task 2 与测试调用）:
  - `parseSemver(raw: string): { raw, major, minor, patch, prerelease, build }`
  - `compareSemver(a: string, b: string): -1 | 0 | 1`
  - `bumpSemver(current: string, level: "patch" | "minor" | "major"): string`
  - `discoverManagedFiles(repoRoot: string): Array<{ relPath, absPath, kind, section? }>`
  - `readManagedVersions(repoRoot: string): { sourceVersion, entries, cargoLockEntries }`
  - `syncVersionFiles(repoRoot: string, targetVersion: string, opts?: { dryRun?: boolean }): { changedFiles: string[], targetVersion: string }`
  - `checkConsistency(repoRoot: string, opts?: { expectedTag?: string | null, strictChangelog?: boolean }): { ok: boolean, version: string, errors: string[], checkedCount: number }`

- [ ] **Step 1: 编写 Task 1 失败测试（RED）**

创建 `scripts/version.test.mjs`，包含临时仿真仓库构造器与针对 SemVer 解析/比较/递增、动态发现 `plugins/*/zpf.toml`、多清单同步（含 `Cargo.lock` 本地包精准更新、不误伤依赖与 `official-plugins/*/zfw.toml`）以及漂移检出的测试：

```javascript
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  bumpSemver,
  checkConsistency,
  compareSemver,
  discoverManagedFiles,
  parseSemver,
  syncVersionFiles,
} from "./version.mjs";

/**
 * 在系统临时目录中创建一个隔离的微型 ZeroFlow 仿真仓库，便于零副作用验证文件读写与 Git 流程。
 */
function createFixtureRepo(initialVersion = "0.1.0") {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "zf-version-test-"));
  const write = (rel, content) => {
    const full = path.join(dir, rel);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, content, "utf8");
  };

  write(
    "Cargo.toml",
    `[workspace]
resolver = "2"
members = [
    "crates/zf-cli",
    "apps/desktop/src-tauri",
    "plugins/zf-runtime-claude",
    "plugins/zf-hook-builtin",
]

[workspace.package]
version = "${initialVersion}"
edition = "2021"

[workspace.dependencies]
anyhow = "1"
serde = { version = "1", features = ["derive"] }
`
  );

  write(
    "crates/zf-cli/Cargo.toml",
    `[package]
name = "zf-cli"
version.workspace = true
`
  );

  write(
    "apps/desktop/src-tauri/Cargo.toml",
    `[package]
name = "zeroflow-desktop"
version.workspace = true
`
  );

  write(
    "plugins/zf-runtime-claude/Cargo.toml",
    `[package]
name = "zf-runtime-claude"
version.workspace = true
`
  );

  write(
    "plugins/zf-hook-builtin/Cargo.toml",
    `[package]
name = "zf-hook-builtin"
version.workspace = true
`
  );

  write(
    "Cargo.lock",
    `# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "anyhow"
version = "1.0.95"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "zeroflow-desktop"
version = "${initialVersion}"
dependencies = [
 "anyhow",
 "zf-cli",
]

[[package]]
name = "zf-cli"
version = "${initialVersion}"

[[package]]
name = "zf-hook-builtin"
version = "${initialVersion}"

[[package]]
name = "zf-runtime-claude"
version = "${initialVersion}"
`
  );

  write(
    "apps/desktop/src-tauri/tauri.conf.json",
    `${JSON.stringify({ productName: "ZeroFlow", version: initialVersion, identifier: "dev.zeroflow.workbench" }, null, 2)}\n`
  );

  write(
    "apps/desktop/package.json",
    `${JSON.stringify({ name: "zeroflow-desktop", private: true, version: initialVersion }, null, 2)}\n`
  );

  write(
    "packages/zeroflow-plugin-sdk/package.json",
    `${JSON.stringify({ name: "@zeroflow/plugin-sdk", version: initialVersion }, null, 2)}\n`
  );

  write(
    "plugins/zf-runtime-claude/zpf.toml",
    `schema = 1

[plugin]
name = "zf.runtime.claude"
version = "${initialVersion}"
description = "Claude adapter"

[contracts]
"zeroflow.runtime" = "^2.0"
`
  );

  write(
    "plugins/zf-hook-builtin/zpf.toml",
    `schema = 1

[plugin]
name = "zf.hook.builtin"
version = "${initialVersion}"
description = "Builtin hook"
`
  );

  // 独立版本化的官方工作流包，严禁被主版本同步覆盖
  write(
    "official-plugins/superpowers/zfw.toml",
    `schema = 1
id = "superpowers"
version = "7.0.0"
`
  );

  return {
    dir,
    cleanup: () => fs.rmSync(dir, { recursive: true, force: true }),
    read: (rel) => fs.readFileSync(path.join(dir, rel), "utf8"),
    write,
  };
}

test("parseSemver / compareSemver / bumpSemver 遵循 SemVer 2.0.0 规则", () => {
  assert.deepEqual(parseSemver("0.1.0"), {
    raw: "0.1.0",
    major: 0,
    minor: 1,
    patch: 0,
    prerelease: [],
    build: null,
  });
  assert.throws(() => parseSemver("01.0.0"));
  assert.throws(() => parseSemver("v0.1.0"));
  assert.throws(() => parseSemver("0.1"));

  assert.equal(compareSemver("0.1.0", "0.1.0"), 0);
  assert.equal(compareSemver("0.1.1", "0.1.0"), 1);
  assert.equal(compareSemver("0.2.0-rc.1", "0.2.0"), -1);
  assert.equal(compareSemver("0.2.0-rc.10", "0.2.0-rc.2"), 1);

  assert.equal(bumpSemver("0.1.0", "patch"), "0.1.1");
  assert.equal(bumpSemver("0.1.3", "minor"), "0.2.0");
  assert.equal(bumpSemver("0.2.3", "major"), "1.0.0");
  assert.equal(bumpSemver("0.2.0-rc.1", "patch"), "0.2.0");
});

test("discoverManagedFiles 动态扫描 plugins/*/zpf.toml 且排除 official-plugins", () => {
  const fixture = createFixtureRepo("0.1.0");
  try {
    fixture.write(
      "plugins/zf-runtime-new/zpf.toml",
      `schema = 1\n\n[plugin]\nname = "zf.runtime.new"\nversion = "0.1.0"\n`
    );
    const files = discoverManagedFiles(fixture.dir).map((f) => f.relPath);
    assert.ok(files.includes("Cargo.toml"));
    assert.ok(files.includes("apps/desktop/src-tauri/tauri.conf.json"));
    assert.ok(files.includes("apps/desktop/package.json"));
    assert.ok(files.includes("packages/zeroflow-plugin-sdk/package.json"));
    assert.ok(files.includes("plugins/zf-runtime-claude/zpf.toml"));
    assert.ok(files.includes("plugins/zf-runtime-new/zpf.toml"));
    assert.ok(!files.some((f) => f.startsWith("official-plugins/")));
  } finally {
    fixture.cleanup();
  }
});

test("syncVersionFiles 精准同步全部受控文件与 Cargo.lock 本地包且不误伤依赖与官方工作流包", () => {
  const fixture = createFixtureRepo("0.1.0");
  try {
    const dry = syncVersionFiles(fixture.dir, "0.2.0", { dryRun: true });
    assert.ok(dry.changedFiles.length >= 6);
    assert.match(fixture.read("Cargo.toml"), /version = "0\.1\.0"/);

    const res = syncVersionFiles(fixture.dir, "0.2.0");
    assert.equal(res.targetVersion, "0.2.0");

    assert.match(fixture.read("Cargo.toml"), /\[workspace\.package\]\nversion = "0\.2\.0"/);
    assert.match(fixture.read("Cargo.toml"), /serde = \{ version = "1"/);
    assert.match(fixture.read("Cargo.lock"), /name = "anyhow"\nversion = "1\.0\.95"/);
    assert.match(fixture.read("Cargo.lock"), /name = "zf-cli"\nversion = "0\.2\.0"/);
    assert.match(fixture.read("Cargo.lock"), /name = "zeroflow-desktop"\nversion = "0\.2\.0"/);
    assert.equal(JSON.parse(fixture.read("apps/desktop/src-tauri/tauri.conf.json")).version, "0.2.0");
    assert.equal(JSON.parse(fixture.read("apps/desktop/package.json")).version, "0.2.0");
    assert.equal(JSON.parse(fixture.read("packages/zeroflow-plugin-sdk/package.json")).version, "0.2.0");
    assert.match(fixture.read("plugins/zf-runtime-claude/zpf.toml"), /version = "0\.2\.0"/);
    assert.match(fixture.read("official-plugins/superpowers/zfw.toml"), /version = "7\.0\.0"/);

    const check = checkConsistency(fixture.dir, { expectedTag: "v0.2.0" });
    assert.equal(check.ok, true, check.errors.join("; "));
  } finally {
    fixture.cleanup();
  }
});

test("checkConsistency 能准确检出单个清单漂移、Cargo.lock 漂移及 Tag 不一致", () => {
  const fixture = createFixtureRepo("0.1.0");
  try {
    fixture.write(
      "plugins/zf-hook-builtin/zpf.toml",
      `schema = 1\n\n[plugin]\nname = "zf.hook.builtin"\nversion = "0.0.9"\n`
    );
    const badPlugin = checkConsistency(fixture.dir);
    assert.equal(badPlugin.ok, false);
    assert.ok(badPlugin.errors.some((e) => e.includes("plugins/zf-hook-builtin/zpf.toml")));

    syncVersionFiles(fixture.dir, "0.1.1");
    const badTag = checkConsistency(fixture.dir, { expectedTag: "v0.1.2" });
    assert.equal(badTag.ok, false);
    assert.ok(badTag.errors.some((e) => e.includes("v0.1.2")));
  } finally {
    fixture.cleanup();
  }
});
```

- [ ] **Step 2: 运行测试确认失败（Verify RED）**

Run: `node --test scripts/version.test.mjs`
Expected: FAIL（无法找到 `./version.mjs` 模块）

- [ ] **Step 3: 编写 `scripts/version.mjs` Part 1 最小实现（GREEN）**

实现 `parseSemver`、`compareSemver`、`bumpSemver`、TOML 区块读写、`Cargo.lock` 本地 workspace 成员包精准读写、JSON 读写、`discoverManagedFiles`、`readManagedVersions`、`syncVersionFiles`、`checkConsistency`。

- [ ] **Step 4: 运行测试确认通过（Verify GREEN）**

Run: `node --test scripts/version.test.mjs`
Expected: PASS（4/4 tests passing）

- [ ] **Step 5: 在真实仓库上试跑 `checkConsistency` 并提交 Task 1**

Run: `node -e 'import("./scripts/version.mjs").then(m => console.log(m.checkConsistency(process.cwd())))'`
Expected: `{ ok: true, version: '0.1.0', errors: [], checkedCount: ... }`

```bash
git add scripts/version.mjs scripts/version.test.mjs
git commit -m "feat(version): 新增 SemVer 核心模块与全仓多清单版本同步校验"
```

---

### Task 2: `CHANGELOG.md` 读写、Release Notes 提取、Git 操作与完整 CLI

**Files:**
- Modify: `scripts/version.mjs`
- Modify: `scripts/version.test.mjs`

**Interfaces:**
- Consumes: Task 1 导出的 `parseSemver`, `compareSemver`, `bumpSemver`, `syncVersionFiles`, `checkConsistency`
- Produces:
  - `validateReleaseNotes(rawNotes: string): string`
  - `updateChangelog(repoRoot: string, opts: { version: string, date: string, notes?: string, fromUnreleased?: boolean, repoUrl?: string, dryRun?: boolean }): { content: string, normalizedNotes: string, existed: boolean }`
  - `extractReleaseNotes(changelogContent: string, version: string): string`
  - `getStatus(repoRoot: string): { version, latestTag, commitsSinceTag, clean, branch, consistency, managedCount }`
  - `runRelease(repoRoot: string, opts: { bump?: string, version?: string, notes?: string, fromUnreleased?: boolean, initBaseline?: boolean, allowMajorFromZero?: boolean, date?: string, dryRun?: boolean }): { version, tag, commitHash, branch, changedFiles, notes }`
  - CLI 入口：`status [--json]`、`check [--tag vX.Y.Z] [--strict-changelog]`、`bump <level|X.Y.Z> [--dry-run]`、`notes <X.Y.Z>`、`release ...`

- [ ] **Step 1: 在 `scripts/version.test.mjs` 追加 Task 2 失败测试（RED）**

在 `scripts/version.test.mjs` 中为仿真仓库增加 `initGitRepo(dir)` 辅助函数（配置本地测试 user.name/user.email 并完成初始提交），新增测试覆盖：
1. `validateReleaseNotes`：拒绝空内容、拒绝缺少 `### ` 分类标题、拒绝缺少 `- ` 列表项、拒绝非法标题、规范化合法中文变更条目；
2. `updateChangelog` 与 `extractReleaseNotes`：
   - `CHANGELOG.md` 不存在时自动初始化标准中文头部并插入首个版本及 `[0.1.0]: .../releases/tag/v0.1.0` 链接；
   - 连续发布 `0.1.1` 时自动生成 `[0.1.1]: .../compare/v0.1.0...v0.1.1` 且 `[Unreleased]` 指向 `v0.1.1...HEAD`；
   - `--from-unreleased` 自动消费并清空 `[Unreleased]` 区块；
   - 重复写入同一版本号报错；
   - `extractReleaseNotes` 精确提取目标版本正文，对不存在版本报错；
3. `runRelease` 端到端全流程（真实临时 Git 仓库）：
   - 首次 `--version 0.1.0 --init-baseline` 成功生成 `CHANGELOG.md`、`chore(release): v0.1.0` 提交与 Annotated Tag `v0.1.0`，且 `checkConsistency(..., { expectedTag: "v0.1.0", strictChangelog: true })` 通过；
   - 非基线时再次用同版本 `0.1.0` 被拒绝；
   - 脏工作区被拦截拒绝执行；
   - `0.x -> 1.0.0` 通过 `--bump major` 未带 `--allow-major-from-zero` 被拦截，带标志或 `--version 1.0.0` 可放行；
   - 正常 `--bump patch` 与 `--bump minor` 同步全部受控文件 + `Cargo.lock` + `CHANGELOG.md`，生成独立 `chore(release): vX.Y.Z` 提交与含变更正文的 Annotated Tag；
   - CLI 子进程调用 `node scripts/version.mjs notes 0.1.1`、`status --json`、`check --tag v0.1.1 --strict-changelog` 均返回预期输出与退出码。

- [ ] **Step 2: 运行测试确认新增用例失败（Verify RED）**

Run: `node --test scripts/version.test.mjs`
Expected: FAIL（新增导出函数尚未定义）

- [ ] **Step 3: 完善 `scripts/version.mjs` Part 2 与完整 CLI 实现（GREEN）**

实现：
- `validateReleaseNotes`（允许的中文分组：`破坏性变更`、`新增`、`变更`、`修复`、`优化`、`移除`、`安全`）
- `updateChangelog`（自动初始化标准模板、防重复版本、支持 `--from-unreleased` 消费清空、自动维护底部 GitHub Compare / Release 链接）
- `extractReleaseNotes`
- `checkConsistency` 接入 `strictChangelog` 校验（校验 `CHANGELOG.md` 存在目标版本章节且正文非空）
- Git 工具函数（全部使用 `execFileSync("git", ...)`，无 shell 拼接注入风险）
- `getStatus` 与 `runRelease`（按规格 5.3 执行全部前置校验、`--dry-run`、同步落盘、自检、`git add` 受控文件、`git commit -m "chore(release): vX.Y.Z"`、`git tag -a vX.Y.Z -F -` 并打印后续手动推送提示，严禁调用 `git push`）
- 完整 CLI 参数解析与中文帮助信息（`--help`、`status`、`check`、`bump`、`notes`、`release`，支持 `--notes-stdin`、`--notes-file`、`--from-unreleased`、`--init-baseline`、`--allow-major-from-zero`、`--date`、`--dry-run`、`--json`、`--tag`、`--strict-changelog`）

- [ ] **Step 4: 运行全套测试确认通过（Verify GREEN）**

Run: `node --test scripts/version.test.mjs`
Expected: PASS（全部测试用例 0 失败）

- [ ] **Step 5: 在真实仓库验证 `status` 与 `check` 命令并提交 Task 2**

Run: `node scripts/version.mjs status && node scripts/version.mjs check`
Expected: 清晰输出当前 `0.1.0` 状态且 `check` 退出码 0。

```bash
git add scripts/version.mjs scripts/version.test.mjs
git commit -m "feat(version): 完善 CHANGELOG 读写、发布流水线与 CLI 命令"
```

---

### Task 3: 消除前端 `AboutModal.tsx` 版本号硬编码

**Files:**
- Modify: `apps/desktop/vite.config.ts:1-15`
- Modify: `apps/desktop/src/vite-env.d.ts:1`
- Modify: `apps/desktop/src/components/AboutModal.tsx:14-16`

**Interfaces:**
- Consumes: `apps/desktop/package.json` 的 `version` 字段
- Produces: 构建期全局只读常量 `__ZF_APP_VERSION__: string`

- [ ] **Step 1: 修改 `apps/desktop/vite.config.ts` 从 `package.json` 注入 `__ZF_APP_VERSION__`**

```typescript
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const desktopPkg = JSON.parse(
  fs.readFileSync(path.join(__dirname, "package.json"), "utf8"),
) as { version: string };

export default defineConfig({
  plugins: [react()],
  define: {
    // 从 apps/desktop/package.json 注入构建期兜底版本，避免前端源码硬编码漂移
    __ZF_APP_VERSION__: JSON.stringify(desktopPkg.version),
  },
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
});
```

- [ ] **Step 2: 在 `apps/desktop/src/vite-env.d.ts` 声明 `__ZF_APP_VERSION__`**

```typescript
/// <reference types="vite/client" />

/** 由 vite.config.ts 从 apps/desktop/package.json 注入的构建期应用版本号 */
declare const __ZF_APP_VERSION__: string;
```

- [ ] **Step 3: 修改 `apps/desktop/src/components/AboutModal.tsx` 使用 `__ZF_APP_VERSION__`**

将第 14–15 行：
```typescript
/** 构建配置兜底版本号（与 apps/desktop/package.json、tauri.conf.json 保持一致） */
const FALLBACK_VERSION = "0.1.0";
```
替换为：
```typescript
/** 构建期从 apps/desktop/package.json 注入的兜底版本号（桌面运行时优先读取 Tauri getVersion） */
const FALLBACK_VERSION = __ZF_APP_VERSION__;
```

- [ ] **Step 4: 验证前端类型检查、生产构建与 Rust 编译校验**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
Expected: 0 TypeScript errors，Vite 生产构建成功（exit 0）。

Run: `cargo check -p zeroflow-desktop`
Expected: 0 errors, 0 warnings（exit 0）。

- [ ] **Step 5: 提交 Task 3**

```bash
git add apps/desktop/vite.config.ts apps/desktop/src/vite-env.d.ts apps/desktop/src/components/AboutModal.tsx
git commit -m "refactor(desktop): AboutModal 兜底版本号改为构建期自动注入"
```

---

### Task 4: 升级 `.github/workflows/release.yml` CI 版本防漂移门禁与 Release Notes 自动填充

**Files:**
- Modify: `.github/workflows/release.yml`

**Interfaces:**
- Consumes: `node scripts/version.mjs check --tag <tag> --strict-changelog`、`node scripts/version.mjs check`、`node scripts/version.mjs notes <version>`
- Produces: GitHub Actions `verify-version` 前置门禁 Job 与 `publish-release` 自动提取 `CHANGELOG.md` 正文能力

- [ ] **Step 1: 在 `.github/workflows/release.yml` 新增前置 `verify-version` Job**

在 `jobs:` 下新增 `verify-version`（运行于 `ubuntu-latest`）：
- `actions/checkout@v4`
- `actions/setup-node@v4`（`node-version: 22`）
- 校验脚本：
  - 当 `${GITHUB_REF}` 为 `refs/tags/v*` 时执行：`node scripts/version.mjs check --tag "${GITHUB_REF_NAME}" --strict-changelog`
  - 否则（手动 `workflow_dispatch`）执行：`node scripts/version.mjs check`
- `build-installers` 增加 `needs: verify-version`。

- [ ] **Step 2: 更新 `publish-release` Job 自动提取 `CHANGELOG.md` 发布说明**

在 `publish-release` 的 `steps:` 中：
- 添加 `actions/checkout@v4` 与 `actions/setup-node@v4`（`node-version: 22`）；
- 新增 `Extract release notes from CHANGELOG.md` 步骤（条件 `startsWith(github.ref, 'refs/tags/v') || inputs.create_release == true`）：
  - 解析 `VERSION`（从 Tag 或 `inputs.version` 剥离前缀 `v`）；
  - 尝试执行 `node scripts/version.mjs notes "${VERSION}" > release-notes.md`；
  - 命中则输出 `has_notes=true`，未命中（仅手动试构建填写临时版本号时可能发生）则输出 `has_notes=false` 并清理空文件；
- 在 `Publish GitHub Release` 拆分为两个互斥条件步骤（避免向 `softprops/action-gh-release@v2` 传递空的 `body_path` 引发路径报错）：
  - 当 `steps.notes.outputs.has_notes == 'true'`：传入 `body_path: release-notes.md` 且 `generate_release_notes: false`；
  - 当 `steps.notes.outputs.has_notes != 'true'`：不传 `body_path`，使用 `generate_release_notes: true` 兜底。

- [ ] **Step 3: 验证 YAML 语法合法性**

Run: `node -e 'import("node:fs").then(fs => import("./apps/desktop/node_modules/js-yaml/dist/js-yaml.mjs").then(yaml => { const doc = yaml.load(fs.readFileSync(".github/workflows/release.yml", "utf8")); console.log("Jobs:", Object.keys(doc.jobs)); }))'`
Expected: 成功解析并输出 `Jobs: [ 'verify-version', 'build-installers', 'publish-release' ]`（exit 0）。

- [ ] **Step 4: 提交 Task 4**

```bash
git add .github/workflows/release.yml
git commit -m "ci(release): 增加版本一致性前置门禁并自动读取 CHANGELOG 作为发布说明"
```

---

### Task 5: 编写并压力测试配套 Skill（`.agents/skills/version-release/`）并更新 `AGENTS.md` 与 `docs/packaging.md`

**Files:**
- Create: `.agents/skills/version-release/SKILL.md`
- Create: `.agents/skills/version-release/references/changelog-and-semver.md`
- Modify: `AGENTS.md:1-25`
- Modify: `docs/packaging.md:130-150`

**Interfaces:**
- Consumes: `node scripts/version.mjs` 全部子命令与设计规范第 3–6 章约定
- Produces: 可被 Antigravity / Codex / Pi / OpenCode 自动发现的 `version-release` Skill 与 `AGENTS.md` 强制触发规则

- [ ] **Step 1: 执行 Skill 基线压力测试（RED — 无 Skill 场景）**

遵循 `writing-skills` TDD 规范，使用 `invoke_subagent`（`research` 只读代理）运行 2 个压力场景（不提供 Skill 内容），观察并记录代理在没有 Skill 时的默认行为与常见合理化借口：
- 场景 1（紧迫 + 沉没成本）：刚在 ZeroFlow 修复了一个重要 bug 准备收尾提交，用户催着快结束，看代理会不会手工改单个 `Cargo.toml` / `tauri.conf.json`、忘记改 `plugins/*/zpf.toml` 与 `Cargo.lock`、跳过 `CHANGELOG.md`、或直接跑 `git tag` / `git push`。
- 场景 2（边界判断）：代理刚在 `0.1.x` 阶段做了一个不兼容配置字段改动，同时还修改了 `official-plugins/superpowers/zfw.toml`，看代理会不会擅自升级到 `1.0.0` 或把 `zfw.toml` 版本也改成 `0.x`，或者把纯 `docs:` 提交也乱打 Tag。

- [ ] **Step 2: 编写 `.agents/skills/version-release/SKILL.md` 与 `references/changelog-and-semver.md`（GREEN）**

严格遵循 `skill-creator` 与 `writing-skills` 规范：
- Frontmatter 仅包含 `name: version-release` 与 `description`；`description` 采用第三人称、以触发条件开头（"Use when..."），**绝不在 description 中总结工作流步骤**，同时覆盖中英文关键词（发版、版本改动、升级版本号、CHANGELOG、打 tag、version bump、release、check version drift）；
- 正文保持精炼（< 500 词 / 高信号密度），针对 Step 1 暴露的具体失败模式与合理化借口给出显式反制：
  1. 触发判定表（必发版 vs 跳过发版，单次需求只在最终收尾打一个版本）；
  2. 6 步标准发版工作流（业务提交分离 → `status` → 判定 SemVer 与撰稿中文变更点 → `scripts/version.mjs release --bump <level> --notes-stdin` → `check --tag` 复核 → 输出手动 `git push` 指引）；
  3. 常见合理化借口反制表与 Red Flags 清单（禁止手工改单文件、禁止直接 `git tag` / `git tag -f`、禁止擅自升 `1.0.0`、禁止自动 `git push`、禁止动 `official-plugins/*.zfw`）；
  4. 指向 `references/changelog-and-semver.md` 的单层参考链接。
- `references/changelog-and-semver.md` 包含：
  - `0.x.y` vs `1.x.y` 详细 SemVer 判定矩阵；
  - 7 个标准中文分类小节及高质量 vs 低质量变更条目对比范例；
  - 特殊场景处理：预发布版本（`--version 0.2.0-rc.1`）、从 `[Unreleased]` 发布（`--from-unreleased`）、首次基线初始化（`--init-baseline`）、多 commit 合并发版与 Worktree/分支 Tag 注意事项。

- [ ] **Step 3: 带 Skill 复测相同压力场景并修补漏洞（GREEN / REFACTOR）**

将刚编写的 `SKILL.md` 与 `references/changelog-and-semver.md` 提供给新的只读 subagent 重跑 Step 1 两个压力场景，核实代理 100% 遵守全部规则（不手工改清单、使用 `scripts/version.mjs release`、不擅自升 `1.0.0`、不碰 `zfw.toml`、业务提交与发布提交分离、绝不自动 `git push`）。如发现任何新漏洞，立即补充反制规则并复测至全部通过。

- [ ] **Step 4: 更新 `AGENTS.md` 与 `docs/packaging.md`**

- 在 `AGENTS.md` 第一章「工程红线」的 `Git 约定` 下方新增「**版本管理与自动发版红线**」条款，强制声明唯一真相源、`node scripts/version.mjs` 统一入口以及面向用户改动收尾提交时必须调用 `.agents/skills/version-release/SKILL.md`；
- 在 `docs/packaging.md` 第五章「触发方式」更新推荐发版流程（先经 `version-release` Skill 或 `node scripts/version.mjs release` 生成发布提交与本地 Tag，再手工推送 Tag 触发 CI），并说明 CI 会先通过 `verify-version` 门禁校验 Tag 与清单及 `CHANGELOG.md` 一致性，并自动提取 `CHANGELOG.md` 中文内容作为 GitHub Release 正文。

- [ ] **Step 5: 提交 Task 5**

```bash
git add .agents/skills/version-release/ AGENTS.md docs/packaging.md
git commit -m "feat(skill): 新增版本管理与自动发版 Skill 并同步 AGENTS 与打包文档"
```

---

### Task 6: 全仓验收与执行首个 `v0.1.0` 基线闭环

**Files:**
- Create（由 `scripts/version.mjs release` 自动生成）: `CHANGELOG.md`

**Interfaces:**
- Consumes: Task 1–5 产出的全部脚本、前端修改、CI 与 Skill
- Produces: 根目录 `CHANGELOG.md`、`chore(release): v0.1.0` 发布提交与本地 Annotated Tag `v0.1.0`

- [ ] **Step 1: 全套自动化验证（Verification Before Completion）**

依次运行并亲查完整输出：
1. `node --test scripts/version.test.mjs` — 全部通过（0 failures）
2. `node scripts/version.mjs status` 与 `node scripts/version.mjs check` — 全部受控文件一致（exit 0）
3. `cd apps/desktop && npx tsc --noEmit && npm run build` — 0 errors
4. `cargo check -p zeroflow-desktop` — 0 errors, 0 warnings
5. `git status --short` — 工作区完全洁净

- [ ] **Step 2: 使用落地后的新机制执行首个 `v0.1.0` 基线发布**

先预览 `--dry-run`：
```bash
node scripts/version.mjs release --version 0.1.0 --init-baseline --dry-run --notes-stdin <<'EOF'
### 新增
- **多智能体动态工作流引擎与编排工作台**：提供 Rust 核心编排引擎、Tauri v2 + React 19 桌面端工作台、`zf` CLI、宿主真相金库与工作区 `.zeroflow/` 镜像、审批与 Gerrit 风格产物评审中心。
- **ZeroPluginFW 插件生态与多运行时适配**：内置 3 个核心静态插件、14 个随仓动态插件（支持多 AI Runtime、飞书通道、桌面通知与 Git/本地市场）及 `@zeroflow/plugin-sdk`。
- **桌面端 Modern UI 与三平台打包体系**：提供沉静纸页架构、多主题与亮/暗双模式支持，以及 Windows / macOS / Linux 三平台一键打包与 GitHub Actions 自动发布流水线。
- **统一版本号管理与发版闭环**：建立基于根 `Cargo.toml` 的全仓版本同步/校验脚本 `scripts/version.mjs`、`CHANGELOG.md`、CI 防漂移门禁与配套项目级发版 Skill（`version-release`）。
EOF
```
确认预览输出无误后，去掉 `--dry-run` 正式执行生成 `CHANGELOG.md`、`chore(release): v0.1.0` 提交与本地 Annotated Tag `v0.1.0`。

- [ ] **Step 3: 最终闭环复核（严禁 `git push`）**

依次运行并核验真实输出：
1. `node scripts/version.mjs check --tag v0.1.0 --strict-changelog` — exit 0
2. `node scripts/version.mjs notes 0.1.0` — 准确输出 `v0.1.0` 中文变更正文
3. `git tag -n99 v0.1.0` — 确认是 Annotated Tag 且附注包含变更摘要
4. `git log -n 6 --oneline --decorate` — 确认提交记录清晰、业务提交与 `chore(release): v0.1.0` 分离、Tag 精准落在发布提交上
5. `git status --short` — 工作区完全干净

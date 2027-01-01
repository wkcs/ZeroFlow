---
name: testing-discipline
description: Use when writing, modifying, speeding up, or troubleshooting Rust cargo tests, frontend bun tests, or Node script tests in ZeroFlow, or when verifying a bugfix regression before claiming completion (编写测试、回归测试、排查 flaky 测试、测试反模式自检).
---

# ZeroFlow 分层测试纪律与排障指南（`testing-discipline`）

## 核心原则

**把测试火力聚焦在真实高危不变量，拒绝低价值脆弱噪音；每次核心回归必须先红后绿（RED → GREEN），且零 `sleep`、零墙钟耗时、零跨文件污染。**

完整测试策略见 [`docs/engineering/testing-and-verification.md`](../../../docs/engineering/testing-and-verification.md)。

---

## 一、写测试前先做「准入 5 问」

新增任何永久测试前逐条核验；任一条为「否」，改用编译、静态护栏或实景验证证明，不要写脆单测：

1. **能否指名具体高危回归？**（数据丢失、安全/Hook 绕过、并发竞态、SQLite 迁移崩溃、协议/解析破坏、Worktree/跨平台路径错误、核心状态机或流式对账错乱）
2. **是否调用真实入口且尽量少 Mock？**
3. **预期值是否显式硬编码，而非复用生产逻辑计算？**
4. **回滚本次业务改动后，该用例是否稳定失败？**
5. **是否放在最便宜的归属层，且优先追加到已有测试文件？**（避免一个 Bug 建一个孤立文件）

> **明确不写单元测试的场景**：纯 CSS 样式与 class 字符串、静态文案/常量枚举盘点（由 `scripts/guardrails.mjs` 守门）、仅断言 mock 调用次数的胶水测试、第三方库既有行为。

---

## 二、标准 RED → GREEN 回归工作流

1. **定位归属层与目标文件**：
   - Rust 核心逻辑 → 对应 `crates/<crate>/` 或 `plugins/<plugin>/` 内既有测试模块；
   - 桌面宿主跨模块联动 → `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs`；
   - 前端纯逻辑/状态 Store → `apps/desktop/tests/<domain>.test.ts`（如 `flowSessionStore.test.ts`、`modalStack.test.ts`）；
   - 仓库工程脚本 → `scripts/*.test.mjs`。
2. **先看失败（RED）**：先写最小复现用例，在修复生效前运行定向测试命令，确认它因预期缺陷失败（而非编译错误或拼写错）。
3. **最小修复并验证通过（GREEN）**：实施最小改动，重跑同一目标用例确认稳定通过；若属于异步/并发测试，连续重跑多次（如 `bun test <file> --rerun-each 5`）确认零抖动。
4. **检查关联面**：收口前按改动范围补跑对应 crate 测试、`apps/desktop` 全部 `bun test` 及 `node scripts/guardrails.mjs --changed`。

---

## 三、反模式与跨平台避坑清单

提交任何测试代码前，逐项排查 diff 中是否出现以下禁用写法：

- **禁固定 `sleep` 与轮询赌时序**：严禁 `thread::sleep`、`tokio::time::sleep`、`Bun.sleep`、`setTimeout` 等异步完成；改用 channel / `Notify` / 状态收敛 / 显式条件等待（带合理超时上限）。
- **禁墙钟耗时断言**：严禁 `expect(elapsedMs).toBeLessThan(...)`；改用确定性操作计数或构造可明确暴露复杂度退化的输入。
- **禁 `mock.module` 跨文件污染**：`bun test` 默认同进程共享模块表，严禁使用 `mock.module` 污染其他测试文件，也不要引入低速 `--isolate`；通过参数依赖注入或纯函数边界隔离。
- **禁依赖生产 `$ZF_HOME` 或外网**：使用 `tempfile::TempDir` 或 `fs.mkdtempSync` 并在结束后清理。
- **Windows 句柄先关再删**：删除临时目录前必须先释放 SQLite 连接、watcher 与子进程句柄，防止 Windows `EBUSY`。
- **新 Worktree 前端依赖**：若 `cd apps/desktop && bun test` 报缺 `react`/`js-yaml`/`elkjs`，先执行 `cd apps/desktop && yarn install --frozen-lockfile`。
- **SDK 跨仓说明**：`packages/zeroflow-plugin-sdk/test/sdk.test.mjs` 依赖同级目录 `../ZeroPluginFW`；若独立 worktree 未并排检出该仓库，如实注明环境前置，不误判回归。

---

## 四、定向命令速查（迭代期跑定向，收口期跑变更面）

```bash
# Rust 定向单测
cargo test -p <crate> <test_name_filter>

# 桌面宿主 E2E
cargo test -p zeroflow-desktop --test desktop_backend_e2e

# 前端定向单测与稳定性复跑
cd apps/desktop && bun test tests/<file>.test.ts
cd apps/desktop && bun test tests/<file>.test.ts --rerun-each 5

# 工程脚本测试
node --test scripts/guardrails.test.mjs scripts/version.test.mjs
```

---

## 五、常见借口反制

| 常见借口 | 事实与硬性要求 |
| --- | --- |
| “代码已经改完了，直接补个测试跑通就行” | 没见过它失败就无法证明它真能拦住该 Bug；必须先验证回滚/未修状态下用例确实失败（RED）。 |
| “顺手给按钮 class 或文案多写几个单测拉高覆盖率” | 脆弱 UI 单测一改样式就爆红、毫无保护价值；样式与文案交由类型检查、护栏脚本与实景预览验证。 |
| “Windows 上偶发超时，加个 `sleep(500)` 或 `--retry` 吧” | 掩盖竞态与句柄泄漏只会把定时炸弹埋进 CI；根治异步同步点或句柄释放。 |
| “懒得找现有测试文件，新建个 `fix_123.test.ts` 省事” | 孤立单测碎片化维护成本极高；优先追加到归属域的既有测试文件中。 |
| “每次小改都跑全仓 `cargo test --workspace` 更稳” | 迭代期全仓跑耗时且占满机器资源；迭代期定向跑目标 crate/文件，收口前再跑完整变更面验证。 |

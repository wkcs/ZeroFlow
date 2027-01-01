# 测试策略、准入标准与反模式清单

本文档定义 ZeroFlow 仓库的分层测试金字塔、测试准入标准、严格禁止的反模式以及各层级的定向执行命令。编写、重构或排查任何测试前，建议同步加载 `.agents/skills/testing-discipline/SKILL.md`。

---

## 一、ZeroFlow 分层测试金字塔

| 层级 | 覆盖对象 | 工具与位置 | 典型耗时 |
| --- | --- | --- | --- |
| **L1：Rust 单元与契约测试** | DAG/状态机、DSL 解析、Hook 拦截规则、金库与 BLAKE3、SQLite 迁移、IPC RBAC、Worktree 引擎、用量解析、Runtime 适配器 | `cargo test -p <crate>`（分布在 `crates/*` 与 `plugins/*`） | 秒级（定向） |
| **L2：桌面宿主后端 E2E** | `WorkbenchBackend` 全链路命令、会话、事件流与多模块协作 | `cargo test -p zeroflow-desktop --test desktop_backend_e2e` | 十秒级 |
| **L3：前端纯逻辑与状态单测** | `flowSessionStore`、`optimisticHumanMessage`、`modalStack`、`edgeRouter`、`elkLayout`、`settingsFilter`、`pluginUiBridge` 等 | `cd apps/desktop && bun test`（`apps/desktop/tests/*.test.ts`） | < 2 秒 |
| **L4：工程脚本与插件 SDK 测试** | 版本管理脚本、静态护栏脚本、JS/TS 插件 SDK | `node --test scripts/version.test.mjs scripts/guardrails.test.mjs`；`packages/zeroflow-plugin-sdk/test/sdk.test.mjs` | 秒级 |
| **L5：静态工程护栏** | i18n 键对齐、文案去 AI 味、文档路径、CSS Tokens、原生 `<select>`、Windows 子进程、单文件棘轮 | `node scripts/guardrails.mjs`（或 `--changed`） | < 1 秒 |
| **L6：浏览器高仿真实景验收** | Desk & Sheet 视觉布局、亮暗双模式、中英双语、画布交互、宽窄视口、控制台零报错 | `cd apps/desktop && npm run dev` → `http://localhost:1420`（见 `.agents/skills/verify-desktop-ui/SKILL.md`） | 人工/浏览器走查 |

---

## 二、测试准入标准：什么必测，什么不写脆单测

借鉴高信噪比测试工程实践，把测试投入集中在真正会带来代价高昂回归的地方，避免用低价值脆弱单测拖慢研发与 CI：

### 2.1 必写精准测试（先红后绿 RED → GREEN）

以下变更**必须**附带精准自动化测试，且在实施修复前先确认新测试失败、修复后通过：

1. **确定性编排与状态机**：节点流转、DAG 环检测、动态展开上限、子流收敛、审批挂起与恢复。
2. **安全与隔离边界**：`zf hook pre-tool` 路径防护（防绕过 + 零误杀）、敏感凭证拦截、IPC RBAC 鉴权、`.zfw` 验签与路径穿越防护。
3. **数据持久化与迁移**：SQLite `ALTER TABLE` 存量库升级、宿主真相金库与 `.zeroflow/` 镜像漂移校验与重建、原子事务更新。
4. **协议、解析与跨平台路径**：DSL/YAML 解析、各 Runtime CLI/ACP 输出解析、远端 SSH/WSL 协议编解码、Worktree Git 操作、跨平台路径与快捷键判定。
5. **关键前端非渲染逻辑**：流式与乐观消息对账（`flowSessionStore` / `optimisticHumanMessage`）、浮层 Escape 栈（`modalStack`）、画布路由/布局算法（`edgeRouter` / `elkLayout` / `snapGuides`）、插件桥接安全边界。

### 2.2 测试准入 5 问（新增测试前自检）

新增任何永久测试用例前，确认以下 5 项均成立：

1. **能说出具体高危回归吗？**（数据丢失、安全绕过、并发竞态、协议/解析破坏、跨平台路径或核心状态错乱）
2. **调用了真实入口且最小化 Mock 吗？**
3. **断言预期是显式硬编码的事实，而非复制生产公式算出来的吗？**
4. **回滚本次改动后，该测试会稳定失败吗？**
5. **是否放在最便宜、最靠近行为归属的一层，且优先追加到已有测试文件（而非一个 Bug 建一个孤立文件）？**

### 2.3 不写脆弱单测的场景（改用类型检查 + 护栏 + 实景证明）

以下改动**不要求、也不应**堆砌脆弱单元测试：

- 纯 CSS 视觉样式、间距、颜色微调、DOM class 字符串断言；
- 静态界面文案内容与逐条枚举常量盘点（i18n 键对齐与去 AI 味已由 `scripts/guardrails.mjs` 静态保证）；
- 仅验证某个 mock 函数被调用了一次、未测试任何真实逻辑的胶水测试；
- 第三方库（React、XYFlow、ELK、rusqlite、serde）自身已保证的通用行为。

---

## 三、测试反模式清单（严禁出现）

1. **禁止固定 `sleep` 等待异步完成**：严禁用 `std::thread::sleep`、`tokio::time::sleep` 或 `Bun.sleep` 赌时序；应等待具体事件通道（channel / oneshot / Notify / 条件谓词带合理超时上限）或使用可控虚拟时钟。
2. **禁止墙钟耗时断言**：严禁写 `expect(elapsedMs).toBeLessThan(500)` 等依赖宿主机瞬时负载的脆弱断言；若需防止算法退化，统计确定性操作次数或构造能让退化明显暴露的输入。
3. **禁止用生产逻辑当 Oracle**：严禁在测试里把被测函数代码抄一遍来算 `expected`，预期值必须独立、明确、可读。
4. **禁止无意义空断言**：严禁只有 `toBeDefined()`、`expect(a || b)` 或不校验错误类型的裸 `toThrow()`。
5. **禁止 `mock.module` 跨文件污染**：`bun test` 默认在同一进程共享模块注册表运行全部测试文件，使用 `mock.module` 会污染后续测试文件且强迫开启低速 `--isolate`。优先通过依赖注入参数或纯函数边界测试。
6. **禁止依赖外网或生产 `$ZF_HOME`**：所有单元测试必须离线确定性运行；隔离环境使用 `tempfile::TempDir` 或 `fs.mkdtempSync`，并在结束时彻底清理。
7. **禁止用 `--retry` 或盲目调大超时掩盖 flaky 测试**：测试抖动必须根治竞态、句柄泄漏或共享全局状态，绝不靠重试糊弄过关。

---

## 四、Windows 稳定性与 Worktree 环境注意事项

- **Windows 文件句柄 `EBUSY`**：测试退出或清理临时目录前，必须先显式 `drop` SQLite 连接、文件监视器（watcher）与子进程句柄，否则 Windows 上 `remove_dir_all` 会报 `EBUSY` / 权限拒绝。
- **控制子进程拉起成本**：Windows 上单次 `git` 或子进程拉起开销远高于 macOS/Linux；测试内避免在循环里反复多次执行 `git config`（可一次写 `.git/config` 或复用测试夹具），且不启动超过 CPU 核心数的并发 worker。
- **新 Git Worktree 跑前端测试**：新建 worktree 默认不含 `apps/desktop/node_modules`。首次在该 worktree 运行 `cd apps/desktop && bun test` 或 `npm run build` 前，若提示缺包（如 `react`、`js-yaml`、`elkjs`），先执行：
  ```bash
  cd apps/desktop && yarn install --frozen-lockfile
  ```
- **插件 SDK 跨仓测试说明**：`packages/zeroflow-plugin-sdk/test/sdk.test.mjs` 依赖同级目录 `../ZeroPluginFW/packages/plugin-sdk/src/index.mjs`；在独立 worktree 下若未并排检出 `ZeroPluginFW`，该测试会明确提示缺少 `@zpf/plugin-sdk` 路径，汇报时如实说明即可，不要误判为业务回归。

---

## 五、迭代期与收口期命令速查

### 迭代期（只跑触及的最小集合，保持快速反馈）

```bash
# Rust 定向编译与单测
cargo check -p <crate>
cargo test -p <crate> <test_name_filter>

# 前端定向单测与类型检查
cd apps/desktop && bun test tests/<target>.test.ts
cd apps/desktop && npx tsc --noEmit

# 静态护栏增量检查
node scripts/guardrails.mjs --changed
```

### 提交收口期（按实际改动切面组合执行，零猜测）

```bash
# 1. 静态工程护栏（全仓）
node scripts/guardrails.mjs

# 2. 若改动前端 / 样式 / i18n
cd apps/desktop && npx tsc --noEmit && npm run build && bun test

# 3. 若改动 Rust 后端 / 桌面宿主
cargo check -p zf-workbench -p zeroflow-desktop
cargo test -p <affected_crates>
# 涉及宿主命令或全链路时补跑：
cargo test -p zeroflow-desktop --test desktop_backend_e2e

# 4. 若改动工程脚本或准备发版
node --test scripts/guardrails.test.mjs scripts/version.test.mjs
node scripts/version.mjs check
```

# 架构边界、多面一致性与状态不变量

本文档在根 `AGENTS.md` 基础上细化 ZeroFlow 的设计理念审查门禁、分层边界、多端同步契约、持久化迁移与状态同步不变量。改动 Rust 后端、Tauri 宿主命令、远端 SSH/WSL 通道、SQLite 表结构或前端流式会话状态前应先核对本规范。

---

## 零、设计理念审查门禁（设计理念永远是第一位）

> **以动态工作流为核心：确定性归引擎，语义归模型，边界靠物理锁，能力皆可插拔。**

设计或评审任何新功能前，先逐条对照根 `AGENTS.md` 第一章六条原则；以下反模式在 ZeroFlow 中**直接否决**：

| 违背设计理念的反模式（直接否决） | 符合 ZeroFlow 理念的正确做法 |
| --- | --- |
| 在 Core 数据结构/模板中硬编码研发领域概念（如写死 TDD、`cargo test`、研发角色枚举、强制 Git 仓库） | 保持 Core 100% 领域无关，领域方法论、角色与模板全部落入独立 `.zfw` 工作流插件包 |
| 在 `zf-bot` 中预定义写死的 Bot 角色枚举或硬编码工作模式，或自建独立 LLM HTTP 客户端 | 只提供正交能力原语由用户自由组合；Bot 统一复用 BYOS `zeroflow:runtime` 插件，复杂交付下沉发起 L2 工作流 |
| 让确定性流转反复唤醒 LLM 当“人肉胶水”，或把权限/只读安全边界写成大段 Prompt 祈祷 | 确定性推进与校验归 Rust 引擎，权限与只读隔离靠 `CapabilityProfile` / `zf hook` / 四层 Verifier 物理锁死 |
| 为图省事直接监听本地 TCP/UDP HTTP 端口，或把工作区 `.zeroflow/` 当可写真相源 | 严格遵守零端口面（用户级本地 IPC + 出站长连接）；唯一真相归 `$ZF_HOME/vaults/`，`.zeroflow/` 仅作单向镜像 |
| 往内置核心塞回大量 MCP 工具或将普通插件静态耦合进 Core | 主干编排走 `zf` CLI，内置 UI MCP 严格限于 3 工具；除 3 个核心必须插件外一律 ZPF v2 动态热加载 |
| 未建立可回放证据与回归评测就做自动修改配置的“黑盒自进化” | 可维可测先于自进化：先有黑匣子轨迹、错因归因与回归 Eval，演进必须版本化生效且可原子回滚 |

---

## 一、Workspace 分层与插件边界

### 1.1 Rust Workspace 职责与依赖方向

```text
表现层:      apps/desktop (React 19 + Vite)  <-- Tauri IPC / Remote SSH·WSL RPC -->  apps/desktop/src-tauri
工作台汇聚:  zf-workbench (聚合编排、Bot、用量、Worktree、资产与远程兼容服务)
业务引擎层:  zf-orchestrator (双核派发/Worktree/execenv) | zf-engine (确定性 DAG/状态机/审批) | zf-bot | zf-usage | zf-market
宿主基础设施: zf-host (ZPF v2 内核/用户级本地 IPC) | zf-vault (宿主真相金库/hidden_command) | zf-store (SQLite WAL) | zf-runtime-kit (ACP/隔离进程)
基础契约层:  zf-contracts (领域模型/DSL/Hook 规则/协议契约)   |   zf-cli (`zf` CLI / `zf daemon` / `zf ui-mcp` / `zf hook`)
```

- **单向依赖原则**：底层契约与存储（`zf-contracts`、`zf-store`、`zf-vault`）不得反向依赖 `zf-workbench` 或桌面宿主。
- **双核职责分离（ADR-004 / ADR-010）**：状态流转、DAG 环检测、并发限流、Worktree 生命周期、BLAKE3 快照与完成客观检查必须 100% 由 Rust 引擎确定性执行；编排 Agent 仅负责与人对话与语义决策。
- **零端口面原则（ADR-011）**：ZeroFlow 本地控制面与 `zf daemon` 不监听任何 TCP/UDP 端口，统一走用户级本地 IPC（Windows SID DACL Named Pipe / Unix `0600` UDS）。

### 1.2 三类插件与资产严格边界

| 类别 | 目录 | 加载方式 | 版本管理 |
| --- | --- | --- | --- |
| 核心必须插件（仅限 3 个） | `plugins/zf-hook-builtin`、`plugins/zf-vcs-git`、`plugins/zf-checker-builtin` | 静态链接进宿主（`Cargo.toml` 明确声明） | 跟随主版本锁步 |
| 其余底层能力插件 | `plugins/zf-runtime-*`、`plugins/zf-market-*`、`plugins/zf-channel-*`、`plugins/zf-notifier-*` | ZPF v2 动态库按需热加载，严禁在核心 crate 中强行静态耦合 | 跟随主版本锁步（动态扫描 `plugins/*/zpf.toml`） |
| 官方工作流插件包 | `official-plugins/*/zfw.toml` | 自包含 `.zfw` 归档安装与快照锁定 | **独立版本化**，严禁被主版本覆盖 |
| 仓库开发技能 vs 产品内置技能 | `.agents/skills/` vs `builtins/skills/` | 前者给开发仓库的 Coding Agent；后者随产品打包注入工作流 Agent | 严格隔离，绝不互拷或混放 |

---

## 二、多面一致性契约（Hit Every Surface）

ZeroFlow 最隐蔽的回归往往是「只改了本地 Tauri 路径，漏了远端 SSH/WSL 或浏览器预览 Mock」。凡新增、重命名或变更后端命令、事件负载或请求/响应结构，必须按以下 6 个切面逐一核对：

| 切面 | 典型文件 | 必须核对项 |
| --- | --- | --- |
| 1. 领域与工作台服务 | `crates/zf-contracts/`、`crates/zf-workbench/src/service.rs`（或对应子模块） | 请求/响应结构体 serde 命名（`snake_case` 与前端对齐）、向后兼容默认值（`#[serde(default)]`） |
| 2. Tauri 本地命令 | `apps/desktop/src-tauri/src/commands.rs`、`apps/desktop/src-tauri/src/lib.rs` | 注册 `#[tauri::command]` 并放入 `generate_handler!`，参数在边界一次校验 |
| 3. 远端 SSH / WSL RPC | `apps/desktop/src-tauri/src/remote/`、`crates/zf-cli/`（`zf daemon` RPC 入口） | 远端分支是否同等支持该命令；若某操作仅限本机，必须返回清晰、可区分的错误而非静默失败 |
| 4. 前端契约与调用层 | `apps/desktop/src/types.ts`、`apps/desktop/src/api.ts` | TypeScript 接口字段、可选性与 `invoke` 命令名/参数键完全匹配 |
| 5. 浏览器高仿真预览 | `apps/desktop/src/preview/mockBackend.ts`、`apps/desktop/src/preview/mockBotBackend.ts` | `http://localhost:1420` 脱离 Tauri 运行时能完整演练新路径、不抛未实现异常，且返回真实合理的工程样例数据 |
| 6. 双语字典与展示 | `apps/desktop/src/i18n/messages/zh-Hans.ts`、`en.ts`、`apps/desktop/src/utils/runtimeDisplay.ts` | 所有新增用户可见文案双语补齐；涉及运行时/模型 ID 一律走友好名映射 |

---

## 三、持久化与状态同步不变量

### 3.1 SQLite 向前兼容迁移铁律

用户本地 `$ZF_HOME` 存有长期历史数据库，严禁只改 `INIT_SQL` 中的 `CREATE TABLE` 而漏写迁移：

1. 在 `crates/zf-store/src/schema.rs`、`crates/zf-usage/src/db.rs` 或 `crates/zf-bot/` 中新增列或表时，**必须**同步在对应初始化迁移入口（如 `crates/zf-store/src/store.rs` 中的 `ALTER TABLE ... ADD COLUMN` 迁移块）补齐幂等检查与升级语句。
2. 新增列必须允许 `NULL` 或携带明确的 `DEFAULT` 值，确保老版本数据库打开后立即可读写，不出现 `no such column` 崩溃。
3. 破坏性多步更新（如替换路径、迁移外键关联行）必须放入同一个 SQLite 事务中原子提交，防止并发读或切换会话观察到半成品状态。
4. 每次新增迁移字段，必须补一条「旧版表结构 → 执行迁移 → 读写新字段」的 Rust 单元测试。

### 3.2 宿主真相金库与生产环境隔离

- **唯一真相源**：`$ZF_HOME/vaults/` 为唯一真相存储，工作区 `$WORKSPACE/.zeroflow/` 仅是单向只读物化镜像，禁止任何代码把 `.zeroflow/` 当可写真相源。
- **保护用户 `$ZF_HOME`**：开发调试、脚本测试与自动化验收严禁读写用户默认生产 `$ZF_HOME`；单元测试统一使用 `tempfile::TempDir`，手工验证显式指定临时 `ZEROFLOW_HOME`。
- **保护运行中守护进程**：严禁在脚本或调试中按名字 `pkill zf` / `killall zeroflow-desktop`；只停止本轮亲手启动并记录了 PID 的进程。

### 3.3 前端流式与快照对账不变量

沿用 `apps/desktop/src/components/chat/flowSessionStore.ts` 与 `apps/desktop/tests/optimisticHumanMessage.test.ts` 的既有实现，维护以下铁律：

1. **流式增量不可被旧快照回退**：后台拉取历史列表或轮询刷新时，不得用早于当前实时写入的旧快照直接覆写正在流式追加的消息数组。
2. **乐观消息身份一致防双浮**：用户刚发送的乐观消息在服务端落盘消息返回时必须通过明确身份/游标对账替换（对齐 `mergeOptimisticHumanMessage`），避免气泡闪烁、重复出现或短暂消失。
3. **广播事件不重载语义**：重置/同步类事件与正常回合完成事件保持明确区分，不把「收到一次状态刷新」误当成「本轮执行刚刚结束」去触发通知或副作用。
4. **React 状态纯度**：严格遵守 Hooks 顺序（绝不在提前 `return` 后调用 Hook）；凡可从 props/store 推导的值在渲染期直接计算，仅将外部订阅或真实副作用放入 `useEffect`。

---

## 四、单文件膨胀与模块化治理

仓库内已存在若干超长历史文件（如 `crates/zf-orchestrator/src/orchestrator.rs`、`apps/desktop/src/styles/layout.css`、`crates/zf-workbench/src/service.rs`、`apps/desktop/src/preview/mockBackend.ts` 等），由 `scripts/guardrails.mjs` 中的 `file-size-ratchet` 规则与 `scripts/guardrails.baseline.json` 锁定当前上限（只降不升）：

- **新建源码文件**：默认上限 **2,500 行**，职责单一清晰；超过阈值即在静态护栏失败。
- **修改存量巨型文件**：优先把新增能力抽取为同级独立子模块（例如 `crates/zf-workbench/src/<domain>.rs` 或 `apps/desktop/src/styles/<domain>.css`），只在原巨型文件保留极薄的转发调用；每当成功拆减存量文件行数后，运行 `node scripts/guardrails.mjs --update-baseline` 永久收紧基线。

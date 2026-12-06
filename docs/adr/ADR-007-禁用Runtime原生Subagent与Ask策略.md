# ADR-007 Runtime 原生交互与 Subagent 管控策略（2026-12 修订）

- 状态：已修订（原决策 2026-12-05，v2.1 修订 2026-12-06）
- 日期：2026-12-06
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：M3

## 背景
现代 Coding Agent CLI（如 Claude Code、Codex、OpenCode、Cursor 等）普遍内置了原生的 `Agent`/`Task` 子代理派发工具与 `AskUserQuestion`/交互式确认机制。
- **原生 Ask 问题**：若放任执行 Agent 或编排 Agent 使用原生提问工具，会导致人类提问绕开 ZeroFlow 审批中心、丢失审计与表单结构，甚至在无交互 TTY 的子进程中造成死锁。
- **原生 Subagent 演进（v2.1 修订）**：早期版本将原生 `Agent`/`Task`/`spawn_agent` 一并禁用以防节点脱轨；但在实际复杂工程任务（如并行代码探索、独立子模块调研、测试日志分析、两阶段代码审查等，参考 `obra/superpowers` 的 Subagent-Driven Development 模式）中，允许节点 Agent 在自身职责边界内调用原生 Subagent 可以显著提升上下文洁净度与执行质量。与此同时，**跨工作流节点的路由、状态更新、交付件注册与向上汇报**仍由 ZeroFlow 确定性引擎 + `zf` CLI/MCP + 编排 Agent 严格托管。

## 选项
- **选项 A：仅在 Prompt 中口头约束**
  - 缺点：大模型遇到不确定需求时极易惯性触发终端 `AskUserQuestion` 导致死锁。
- **选项 B：同时封禁原生 Ask 与原生 Subagent（原 2026-12-05 决策，已修订）**
  - 缺点：剥夺了节点内部并行调研、独立审阅等原生多子代理协作能力，削弱了 Superpowers 等最佳实践的效果。
- **选项 C（当前决策）：分层治理 —— 硬性禁绝原生 Ask 与 `.zeroflow/` 直写，默认放开节点内原生 Subagent，并用编排监督协议收敛跨节点控制权**
  - 优点：
    1. **三层硬性封禁原生 Ask**：CLI 启动黑名单（`--disallowedTools AskUserQuestion,ask_user` / OpenCode `question: deny`）+ `block-native-ask` Hook 拦截 + 非交互封闭 Stdin，100% 保证所有人类提问走 `zf ask`。
    2. **`.zeroflow/` 绝对只读保护**：`protect-zeroflow-dir` Hook 拦截所有 Agent（含其派生的原生子代理）直接读写/修改 `.zeroflow/`（含 `README.md`、`RESUME.md`、`events.jsonl`、`archives/`），所有状态与交付件必须经 `zf` CLI/MCP 落盘。
    3. **放开原生 Subagent（`security_floor.disallow_native_subagent` 默认 `false`）**：节点 Agent 与编排 Agent 可自由使用 Runtime 原生子代理完成节点内部探索、局部调研与自检，同时通过 RBAC 令牌与编排监督闭环确保：**工作流级跨节点派发必须走 `zf dispatch run/resume`，节点完成后必须通过 `zf node report` 向直接派发它的上级编排 Agent 回报**。对高合规工作流仍保留 `security_floor.disallow_native_subagent: true` 可选开关。

## 判定标准
1. 100% 屏蔽底层 Runtime 原生终端提问（`AskUserQuestion`/`ask_user`）与对 `.zeroflow/` 的直接写操作；
2. 默认允许节点内使用原生 Subagent 提升工程质量，且不影响工作流 DAG 追踪、RBAC 边界、交付件校验与归档闭环。

## 决策
选择 **选项 C**：保留 `block-native-ask` 与 `protect-zeroflow-dir` 强制底线；默认放开原生 Subagent（`disallow_native_subagent: false`），并引入**工作流节点专属编排 Agent（`sub-orchestrator`）+ 五步编排监督协议**。

## 影响
- 受影响章节：[04-多Runtime派发与隔离架构](../design/04-多Runtime派发与隔离架构.md)、[05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。
- 受影响实现：`zf-contracts` (`SecurityFloor` / `MANDATORY_SECURITY_HOOKS`)、`zf-hook-builtin` (`block-native-ask`)、`zf-orchestrator` (`execenv` + `OrchestratorIpcHandler`)、`zf-runtime-claude`、`zf-runtime-opencode`。

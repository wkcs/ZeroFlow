# ADR-007 Runtime 原生交互与 Subagent 分层管控策略（2026-12 v3 修订）

- 状态：已修订（原决策 2026-12-05，v2.1 修订 2026-12-06，v3 修订 2026-12-06）
- 日期：2026-12-06
- 决策方式：拍板 + 实测
- 负责人：ZeroFlow 架构组
- 截止：P0 / M3

## 背景
现代 Coding Agent CLI（Claude Code、Codex、OpenCode、Cursor 等）普遍内置原生提问机制（`AskUserQuestion` / `question` / `requestApproval`）与原生子代理能力（`Agent` / `Task` / `spawn_agent`）：
- **原生 Ask 风险**：若放任 Agent 调用终端原生交互提问，会绕过 ZeroFlow 审批中心、丢失表单结构与审计记录，并在无 TTY 子进程中死锁。
- **原生 Subagent 价值**：参考 `obra/superpowers` 的 Subagent-Driven Development 实践，允许节点内部按需使用原生子代理做只读代码探索、日志分析或独立双阶段盲审，能显著保持主上下文洁净与交付质量；而跨工作流节点的调度、状态流转与交付件归档仍由 ZeroFlow 确定性引擎 + 编排 Agent 托管。
- **各 Runtime 能力差异（诚实治理原则）**：不同外部 CLI 对工具黑名单与原生 Hook 的真实支持度差异极大（例如 Claude Code 原生支持 `--disallowedTools` 与 `--settings` PreToolUse Hook，而部分 Tier 2 CLI 不支持），绝不能在能力位中虚报支持或用事后日志冒充事前拦截。

## 选项
- **选项 A：仅在 Prompt 中口头约束**
  - 缺点：大模型在长会话中极易惯性触发原生 Ask 工具导致死锁。
- **选项 B：全盘一刀切禁用原生 Subagent（原 2026-12-05 决策，已废弃）**
  - 缺点：剥夺了节点内部并行探索与独立审查能力，削弱复杂工程质量。
- **选项 C（当前决策）：硬禁原生 Ask、默认放开节点内原生 Subagent、实时原生 Hook + 诚实分级能力声明**
  - 具体防线：
    1. **原生 Ask 实时阻断**：对支持黑名单与原生 Hook 的 Runtime，启动期注入工具黑名单（如 Claude `--disallowedTools AskUserQuestion,ask_user` / OpenCode `permission.question: deny`）+ 原生 `PreToolUse` 调用 `zf hook pre-tool` 实时拒绝 + 封闭交互 stdin；对 Codex `app-server` 的 `requestApproval` 事件，在适配器层真实桥接至 `ApprovalHub`（而非机械拒绝）。
    2. **默认放开节点内原生 Subagent**：`security_floor.disallow_native_subagent` 默认 `false`；仅当高合规工作流显式设为 `true` 时，才在支持工具黑名单的 Runtime 上禁用原生子代理工具。无论是否使用原生子代理，交付件登记（`zf_artifact_register`）与节点上报（`zf_node_report`）均由当前节点主会话统一收口。
    3. **诚实能力分级（Tier 1 / Tier 2）**：各 Runtime 插件的 `probe()` 必须如实上报 `supports_hooks` / `supports_tool_blacklist` / `supports_mcp`，严禁虚报；底层防篡改始终由宿主真相金库（ADR-005）兜底。

## 判定标准
1. 所有人类交互 100% 收口至 ZeroFlow 审批中心，零终端死锁；
2. 节点内默认可使用原生 Subagent，同时跨节点控制流、RBAC 与交付件归档边界不可突破；
3. 各 Runtime 的拦截能力真实透明，杜绝虚假声明。

## 决策
选择 **选项 C**：强制禁绝原生 Ask；默认放开节点内原生 Subagent（保留 `disallow_native_subagent: true` 可选开关）；以 `zf hook pre-tool` 实现真实实时拦截，并以 Runtime 诚实能力分级配合宿主真相金库兜底。

## 影响
- 受影响章节：[01-动态工作流编排语言DSL](../design/01-动态工作流编排语言DSL.md)、[04-多Runtime派发与隔离架构](../design/04-多Runtime派发与隔离架构.md)、[05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。

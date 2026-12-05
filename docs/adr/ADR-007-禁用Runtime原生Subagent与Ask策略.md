# ADR-007 禁用 Runtime 原生 Subagent 与 Ask 策略

- 状态：已决定
- 日期：2026-12-05
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：M3

## 背景
现代 Coding Agent CLI（如 Claude Code、Codex、Cursor 等）普遍内置了原生的 `Agent`/`Task` 子代理派发工具与 `AskUserQuestion`/交互式确认机制。如果放任执行 Agent 或编排 Agent 使用这些原生能力，会导致派发脱离 ZeroFlow 编排图追踪、交付件无法隔离归档、人类提问绕开审批中心甚至让非交互子进程死锁。

## 选项
- **选项 A：仅在 Prompt 中口头禁止**
  - 缺点：大模型在遇到复杂问题或不确定需求时极易惯性触发系统自带工具，不可靠。
- **选项 B：三层硬性强制禁止（CLI 启动黑名单 + PreToolUse Hook 拦截 + 封闭 Stdin 与 `stop-deliverable-guard`）**
  - 优点：在进程参数层面剥夺原生工具可见性，在 Hook 层面兜底拦截并给出纠正提示，在退出守卫层面防止 AI 在普通聊天文本中直接停下来提问。

## 判定标准
必须做到 100% 屏蔽底层 Runtime 原生多代理调度与终端直接提问，保证所有派发与审批均经过 ZeroFlow 核心通道。

## 决策
选择 **选项 B**：三层强制拦截矩阵。

## 理由
只有把“工具不可见（启动参数）+ 尝试即拒绝（Hook）+ 不登记不提问不许退出（Stop Guard）”串联起来，才能适配不同厂商 CLI 的能力差异并实现完整闭环。

## 影响
- 受影响章节：[04-多Runtime派发与隔离架构](../design/04-多Runtime派发与隔离架构.md)、[05-基础Agent与Skills-CLI-Hook规范](../design/05-基础Agent与Skills-CLI-Hook规范.md)、[09-安全模型与工程路线图](../design/09-安全模型与工程路线图.md)。

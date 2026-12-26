---
name: dispatching-parallel-agents
description: 当面对 2 个及以上可无共享状态且无顺序依赖地并行处理的独立任务时使用
---

# 派发并行智能体

## 概述

你将任务委派给拥有隔离上下文的专职智能体。通过精确编写它们的指令与上下文，你可以确保它们保持专注并成功完成任务。它们绝对不应继承你当前会话的上下文或历史记录——由你精确构造它们所需的一切信息。这也能为你的协调工作保留自身上下文空间。

当你遇到多个互不相关的失败（不同的测试文件、不同的子系统、不同的缺陷）时，逐一串行排查会浪费大量时间。每一项排查彼此独立，完全可以并行推进。

**核心原则：** 为每个独立的问题域派发一个智能体，让它们并发工作。

## 何时使用

```dot
digraph when_to_use {
    "Multiple failures?" [shape=diamond, label="存在多处失败？"];
    "Are they independent?" [shape=diamond, label="它们彼此独立吗？"];
    "Single agent investigates all" [shape=box, label="由单个智能体全面排查"];
    "One agent per problem domain" [shape=box, label="每个问题域分配一个智能体"];
    "Can they work in parallel?" [shape=diamond, label="它们能并行工作吗？"];
    "Sequential agents" [shape=box, label="串行派发智能体"];
    "Parallel dispatch" [shape=box, label="并行派发"];

    "Multiple failures?" -> "Are they independent?" [label="是"];
    "Are they independent?" -> "Single agent investigates all" [label="否 - 相关联"];
    "Are they independent?" -> "Can they work in parallel?" [label="是"];
    "Can they work in parallel?" -> "Parallel dispatch" [label="是"];
    "Can they work in parallel?" -> "Sequential agents" [label="否 - 存在共享状态"];
}
```

**适用场景：**
- 3 个及以上测试文件因不同根因失败
- 多个子系统彼此独立地出现故障
- 每个问题无需依赖其他问题的上下文即可独立理解
- 各项排查之间不存在共享状态

**不适用场景：**
- 失败彼此相关（修复一个可能连带修复其他问题）
- 需要理解完整的系统全局状态
- 智能体之间会相互干扰（修改同一批文件或争抢同一资源）

## 执行模式

### 1. 识别独立的问题域

按故障所属模块对失败进行分组：
- 文件 A 的测试：工具审批流
- 文件 B 的测试：批量完成行为
- 文件 C 的测试：中止（Abort）功能

每个域彼此独立——修复工具审批流不会影响中止测试。

### 2. 构建聚焦的智能体任务

每个智能体都应获得：
- **明确范围：** 单个测试文件或单个子系统
- **清晰目标：** 让这组测试通过
- **约束条件：** 不要修改其他无关代码
- **预期输出：** 发现的根因与所作修复的摘要

### 3. 并行派发

在同一条响应中同时发起全部三个子智能体派发——它们将并发运行：

```text
Subagent (general-purpose): "修复 agent-tool-abort.test.ts 中的失败测试"
Subagent (general-purpose): "修复 batch-completion-behavior.test.ts 中的失败测试"
Subagent (general-purpose): "修复 tool-approval-race-conditions.test.ts 中的失败测试"
# 三者同时并发运行。
```

同一条响应中的多次派发调用 = 并行执行。每次响应只派发一次 = 串行执行。

### 4. 审查与集成

当智能体返回结果后：
- 逐一阅读每份摘要
- 核实各项修复之间不存在冲突
- 运行完整测试套件
- 集成全部变更

## 智能体提示词结构

高质量的智能体提示词具备以下特征：
1. **聚焦** —— 只针对一个明确的问题域
2. **自包含** —— 提供理解该问题所需的全部上下文
3. **输出要求明确** —— 清楚规定智能体应返回什么内容

```markdown
修复 src/agents/agent-tool-abort.test.ts 中的 3 个失败测试：

1. "should abort tool with partial output capture" - 期望消息中包含 'interrupted at'
2. "should handle mixed completed and aborted tools" - 快速工具被中止而非正常完成
3. "should properly track pendingToolCount" - 期望得到 3 个结果但实际得到 0 个

这些属于时序/竞态条件问题。你的任务：

1. 阅读该测试文件并理解每项测试所验证的行为
2. 定位根因——究竟是测试时序问题还是实际代码缺陷？
3. 按以下方式修复：
   - 用基于事件的等待替换任意写死的超时等待
   - 若发现 abort 实现存在缺陷，予以修复
   - 若测试是在校验已变更的行为，相应调整测试预期

切勿仅仅通过拉长超时时间来掩盖问题——必须找出真正的原因。

返回：你发现的问题根因及所作修复的摘要。
```

## 常见错误

**❌ 范围过大：** “修好所有测试” —— 智能体会迷失方向
**✅ 范围具体：** “修复 agent-tool-abort.test.ts” —— 范围聚焦

**❌ 缺乏上下文：** “修复竞态条件” —— 智能体不知道问题在哪
**✅ 上下文充分：** 贴出完整报错信息与失败测试名称

**❌ 缺乏约束：** 智能体可能会顺手重构一大片代码
**✅ 明确约束：** “不要修改生产代码”或“仅修复测试文件”

**❌ 输出含糊：** “修好它” —— 你无法知道具体改了什么
**✅ 输出明确：** “返回根因分析与变更摘要”

## 何时不要使用

**相关联的失败：** 修复其中一处可能会连带修好其他处——应先放在一起统一排查
**需要全局上下文：** 理解问题必须俯瞰整个系统全貌
**探索性调试：** 你尚不清楚究竟哪里出了问题
**存在共享状态：** 智能体之间会相互冲突（编辑相同文件、占用相同资源）

## 真实会话案例

**场景：** 一次大规模重构后，3 个文件中出现了 6 处测试失败

**失败详情：**
- `agent-tool-abort.test.ts`：3 处失败（时序问题）
- `batch-completion-behavior.test.ts`：2 处失败（工具未执行）
- `tool-approval-race-conditions.test.ts`：1 处失败（执行计数 = 0）

**决策：** 属于独立域——中止逻辑、批量完成逻辑与竞态条件彼此正交

**派发：**
```
智能体 1 → 修复 agent-tool-abort.test.ts
智能体 2 → 修复 batch-completion-behavior.test.ts
智能体 3 → 修复 tool-approval-race-conditions.test.ts
```

**结果：**
- 智能体 1：将硬编码超时替换为基于事件的等待
- 智能体 2：修复了事件结构缺陷（`threadId` 放错了位置）
- 智能体 3：补充了对异步工具执行完成的等待

**集成：** 所有修复相互独立、无任何冲突，完整测试套件全绿通过

## 验证

智能体全部返回后：
1. **逐一审查摘要** —— 明确具体改了哪些内容
2. **检查潜在冲突** —— 智能体是否编辑了同一段代码？
3. **运行完整测试套件** —— 验证所有修复协同工作正常
4. **抽查核验** —— 智能体也可能犯系统性错误

## ZeroFlow 工作流集成

- 在 ZeroFlow 下，优先在 `zeroflow-plan/v1` 代码块中声明相互独立的子任务，由 `sdd-execute` 在各自隔离的 Git worktree 中并发运行，从而获得独立的状态跟踪、评审门禁以及抗上下文压缩的断点续跑能力。
- 在单个节点内部，也可以使用运行时子智能体来执行彼此独立的只读调研任务。

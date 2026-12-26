---
name: requesting-code-review
description: 当完成任务、实现主要功能后，或在合并前需要验证工作是否符合需求时使用
---

# 请求代码审查（Requesting Code Review）

分派一位代码审查者子智能体（code reviewer subagent），在问题级联扩散之前及早拦截。审查者只接收为评估而精确构造的上下文——绝不继承你当前会话的历史记录。

**核心原则：** 尽早审查，经常审查。

## 何时请求审查

**强制时机：**
- 完成主要功能之后
- 合并到 `main` 分支之前

**可选但极具价值的时机：**
- 陷入僵局时（获取全新视角）
- 重构之前（建立基线检查）
- 修复复杂 bug 之后

**正在执行实现计划？** `superpowers:subagent-driven-development` 会用各自的任务审查者对每个任务逐一审查，且它与 `superpowers:executing-plans` 都会在最后使用 [code-reviewer.md](code-reviewer.md) 进行一次覆盖全分支的终审。请遵循它们的审查步骤；不要在每个任务之后额外叠加你自己的审查。

## 如何发起请求

**1. 获取 git 提交 SHA：**
```bash
BASE_SHA=$(git rev-parse HEAD~1)  # 或: git merge-base origin/main HEAD
HEAD_SHA=$(git rev-parse HEAD)
```

**2. 分派代码审查者子智能体：**

填写 [code-reviewer.md](code-reviewer.md) 中的模板，分派一个 `general-purpose` 子智能体。

**占位符说明：**
- `[DESCRIPTION]` - 对你构建内容的简明摘要
- `[PLAN_OR_REQUIREMENTS]` - 应当达成什么目标
- `[BASE_SHA]` - 起始提交
- `[HEAD_SHA]` - 结束提交

**3. 依据反馈采取行动：**
- 立即修复 Critical 问题
- 在继续推进前修复 Important 问题
- 记录 Minor 问题留待后续处理
- 如果审查者判断有误，以技术推理据理力争

## 常见合理化借口

| 借口 | 事实 |
|------|------|
| “我自己顺手把 diff 看了就行，不用再派审查者” | 你是协调者——在当前上下文里直接看 diff 会烧掉你用来持续推进工作所需的上下文窗口。分派一位审查者子智能体：diff 和评估过程都在它的上下文中完成，只有最终发现会回到你这里。 |
| “审查者需要我整个会话的历史才能理解改动” | 只交给它精确构造的上下文，绝不要给它你的会话历史。这样能让审查者专注于工作产物本身，而不是你的思考过程。 |

## 红旗警告

**绝不：**
- 以“改动很简单”为由跳过审查
- 忽略 Critical 问题
- 带着未修复的 Important 问题继续推进
- 与合理的技术反馈争辩

**如果审查者判断有误：**
- 用技术理由据理力争
- 出示证明其正常工作的代码或测试
- 请求进一步澄清

模板见：[code-reviewer.md](code-reviewer.md)

## ZeroFlow 工作流集成

- 严格基于已注册的 diff/补丁（`zf artifact read --mode diff`）和上游规范（`zf artifact read --mode summary|section`）执行只读审查。
- 将两阶段审查报告（规范符合度 + 代码质量，每条发现均须引用 `file:line`）暂存于 `"$ZF_STAGE_DIR/review-report.md"`，并通过 `zf artifact register --name review-report --from "$ZF_STAGE_DIR/review-report.md"` 进行注册。
- 通过 `zf ledger add --kind deferred_minor --summary "..."` 记录延后处理的 Minor 发现。通过 `zf node finish --output error --summary "..."` 将 Critical/Important 缺陷路由退回处理。

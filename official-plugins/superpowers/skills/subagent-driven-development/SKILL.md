---
name: subagent-driven-development
description: 当在当前会话中执行包含独立任务的实现计划时使用
---

# 子智能体驱动开发（Subagent-Driven Development）

为每个任务分派一个全新的实现者子智能体（implementer subagent），每个任务完成后进行一次任务审查（规范符合度 + 代码质量），并在全部任务完成后进行一次覆盖整个分支的全面终审，以此执行实现计划。

**为什么使用子智能体：** 你将任务委派给拥有独立上下文的专用智能体。通过精确构造它们的指令和上下文，确保它们保持专注并圆满完成任务。子智能体绝不应继承当前会话的上下文或历史记录——你需要精确构造它们所需的一切信息。这也能为你自身保留足够的上下文，用于全局协调工作。

**核心原则：** 每个任务一个全新子智能体 + 任务级审查（规范 + 质量）+ 全面终审 = 高质量、快速迭代

**过程播报：** 在工具调用之间，最多用简短的一句话说明进度——账本（ledger）和工具结果会完整记录过程。

**持续执行：** 在任务与任务之间不要停下来向你的人类协作者确认。一口气执行完计划中的所有任务，不要中途停顿。唯一可以停下来的理由只有下文列出的四种情况，或者所有任务已全部完成。“我应该继续吗？”这类询问和阶段性进度汇报只会浪费对方的时间——对方已经要求你执行计划，照做即可。

**裁决，而非停滞。** 正在执行的计划不会停下来等人类。遇到冲突、歧义、计划缺陷，或原本打算申请突破的上限——由你直接做出裁决。规范（spec）是具有约束力的最高权威，计划是实现规范的论证方案，而你的判断负责解决两者均未明确的问题。每一项决定都按 `Ruling: <你决定了什么> — <原因> — <如果判错的代价>` 的格式记入账本，然后继续推进。错误的裁决最多产生人类协作者看得到且可撤销的返工；而停在半路等待提问，则会浪费对方一整天且毫无收益。

只有以下四件事能让你停下来，且仅限这四件事：不可逆或破坏性的操作；涉及安全敏感的操作；超出当前工作树（worktree）范围且按惯例必须先请示的副作用（如合并、推送到共享分支、公开发布）；以及计划损坏严重到前方的每条路都只能靠猜。遇到这些情况时，停下来询问。

## 适用时机

```dot
digraph when_to_use {
    "Have implementation plan?" [label="已有实现计划？", shape=diamond];
    "Tasks mostly independent?" [label="任务大多相互独立？", shape=diamond];
    "Partner chose inline, or no subagent tool?" [label="协作者选择内联执行，或没有子智能体工具？", shape=diamond];
    "subagent-driven-development" [label="subagent-driven-development", shape=box];
    "executing-plans" [label="executing-plans", shape=box];
    "Manual execution or brainstorm first" [label="先手工执行或进行头脑风暴", shape=box];

    "Have implementation plan?" -> "Tasks mostly independent?" [label="是"];
    "Have implementation plan?" -> "Manual execution or brainstorm first" [label="否"];
    "Tasks mostly independent?" -> "Partner chose inline, or no subagent tool?" [label="是"];
    "Tasks mostly independent?" -> "Manual execution or brainstorm first" [label="否——紧密耦合"];
    "Partner chose inline, or no subagent tool?" -> "executing-plans" [label="是"];
    "Partner chose inline, or no subagent tool?" -> "subagent-driven-development" [label="否"];
}
```

**与 Executing Plans（内联执行）的对比：**
- 每个任务使用全新的子智能体（避免上下文污染），而不是在一个上下文中做完所有任务
- 每个任务完成后立即审查（规范符合度 + 代码质量），而不是只在最后统一审查
- 成本是每个任务和每次审查各消耗一个全新上下文；内联执行则消耗一个主上下文加一个终审上下文
- 两者都在当前会话中运行，共享同一份计划工作区与账本，且任务之间绝不停顿

## 执行流程

```dot
digraph process {
    rankdir=TB;

    subgraph cluster_per_task {
        label="每个任务";
        "Dispatch implementer subagent (./implementer-prompt.md)" [label="分派实现者子智能体（./implementer-prompt.md）", shape=box];
        "Implementer asks questions?" [label="实现者提出问题？", shape=diamond];
        "Answer questions, provide context" [label="解答问题，补充上下文", shape=box];
        "Implementer implements, tests, commits, self-reviews" [label="实现者完成实现、测试、提交与自审", shape=box];
        "Generate review package, dispatch task reviewer (./task-reviewer-prompt.md)" [label="生成审查包，分派任务审查者（./task-reviewer-prompt.md）", shape=box];
        "Spec ✅ and quality approved?" [label="规范 ✅ 且质量通过？", shape=diamond];
        "Fix loop: read references/fix-loop.md before every round" [label="修复循环：每轮开始前阅读 references/fix-loop.md", shape=box];
        "Append completion to ledger, mark todo complete" [label="向账本追加完成记录，将待办标为完成", shape=box];
    }

    "Setup: worktree, ledger check, read plan, pre-flight review" [label="准备：工作树、检查账本、阅读计划、起飞前扫描", shape=box];
    "More tasks remain?" [label="还有剩余任务？", shape=diamond];
    "Final review and finish: read references/final-review.md" [label="终审与收尾：阅读 references/final-review.md", shape=box];
    "Final review clean: delete this plan's workspace" [label="终审通过：删除当前计划的工作区", shape=box];
    "Use superpowers:finishing-a-development-branch" [label="使用 superpowers:finishing-a-development-branch", shape=box, style=filled, fillcolor=lightgreen];

    "Setup: worktree, ledger check, read plan, pre-flight review" -> "Dispatch implementer subagent (./implementer-prompt.md)";
    "Dispatch implementer subagent (./implementer-prompt.md)" -> "Implementer asks questions?";
    "Implementer asks questions?" -> "Answer questions, provide context" [label="是"];
    "Answer questions, provide context" -> "Implementer implements, tests, commits, self-reviews";
    "Implementer asks questions?" -> "Implementer implements, tests, commits, self-reviews" [label="否"];
    "Implementer implements, tests, commits, self-reviews" -> "Generate review package, dispatch task reviewer (./task-reviewer-prompt.md)";
    "Generate review package, dispatch task reviewer (./task-reviewer-prompt.md)" -> "Spec ✅ and quality approved?";
    "Spec ✅ and quality approved?" -> "Append completion to ledger, mark todo complete" [label="是"];
    "Spec ✅ and quality approved?" -> "Fix loop: read references/fix-loop.md before every round" [label="否"];
    "Fix loop: read references/fix-loop.md before every round" -> "Append completion to ledger, mark todo complete" [label="已解决，或在上限处挂起"];
    "Append completion to ledger, mark todo complete" -> "More tasks remain?";
    "More tasks remain?" -> "Dispatch implementer subagent (./implementer-prompt.md)" [label="是"];
    "More tasks remain?" -> "Final review and finish: read references/final-review.md" [label="否"];
    "Final review and finish: read references/final-review.md" -> "Final review clean: delete this plan's workspace";
    "Final review clean: delete this plan's workspace" -> "Use superpowers:finishing-a-development-branch";
}
```

## 准备工作

确保工作在隔离的工作区中进行：使用 `superpowers:using-git-worktrees` 创建新工作树，或核验现有工作树。未经人类协作者明确同意，切勿在 `main`/`master` 分支上直接开始实现。

在分派 Task 1 之前，阅读 [references/branch-guard.md](references/branch-guard.md) 并严格遵守。

会话记忆无法在上下文压缩（compaction）后保留。在真实会话中，失去进度定位的协调者曾重新分派整串已完成的任务——这是观测到代价最高昂的故障。务必在账本文件中跟踪进度，而不仅仅依赖待办列表（todos）。

- 每个计划拥有独立的工作区：在技能开始时，在当前执行的工作树目录中通过绝对路径运行本技能的 `bash scripts/sdd-workspace PLAN_FILE`——它会打印该计划的 git-ignored 目录路径（在 ZeroFlow 下：通过 `scripts/sdd-workspace` 定位至 `$ZF_STAGE_DIR/sdd/`；在 ZeroFlow 之外：`<repo-root>/.superpowers/sdd/`），用于存放**当前**计划的所有产物：账本、任务简报（briefs）、报告、审查包。其他计划的目录绝对不可读写。
- 检查 `<workspace>/progress.md` 是否已存在当前计划的账本。若存在，先阅读 [references/resuming.md](references/resuming.md) 再做任何操作：它会说明该账本属于哪个计划，以及应从何处恢复执行。
- 创建账本时，首行必须写入其身份标识：
  `# SDD ledger — plan: <plan file path>`。
- 账本是你的恢复地图：其中记录的提交记录在 git 中真实存在，即便你的上下文已经不记得曾经创建过它们。上下文压缩后，应信任账本和 `git log`，而非自己的记忆。
- `git clean -fdx` 会销毁位于仓库本地的工作区（因为它属于被 git 忽略的临时目录）；一旦发生这种情况，从 `git log` 中恢复已完成的任务记录。在 ZeroFlow 下，务必将每一条 `Ruling:`、`Deferred Minor` 和里程碑镜像写入 `zf ledger add`，确保裁决和延后处理的 Minor 问题既能抵御 `git clean`，也能跨过上下文压缩。

通读一次计划，记录其中的上下文和全局约束（Global Constraints），并为每个任务创建一条待办项。如果计划指定了规范文件（Spec），也要一并阅读：规范是计划所依据的最高权威，计划内部的冲突必须以规范为准来解决。若计划没有可访问的规范文件，需在账本中注明——在缺乏规范依据下做出的裁决属于临时裁决（provisional）。

在分派 Task 1 之前，阅读 [references/preflight.md](references/preflight.md) 并执行其中描述的冲突扫描。扫描结果表格与相关裁决均应写入账本。

## 模型选择

在能胜任各自职责的前提下选择能力最轻量的模型，以控制成本并提升速度。

**机械性实现任务**（隔离函数、清晰规范、涉及 1-2 个文件）：使用快速、低成本的模型。当计划足够详尽时，大多数实现任务都属于机械性任务。

**集成与判断类任务**（跨多文件协调、模式匹配、问题排查）：使用标准模型。

**架构与设计类任务**：使用当前可用的最强模型。覆盖整个分支的最终审查就属于此类——务必用最强的可用模型来分派它，而不是直接沿用会话默认模型。

**审查任务**：按同样标准选择模型，依据 diff 的规模、复杂度和风险等级做权衡。小型机械性 diff 不需要最强模型；微妙的并发变更则需要。小范围修复 diff 的局部复审（scoped re-review）使用低至中档模型即可。

**修复循环升级（第 4-5 轮）**：使用比卡住的实现者高出至少一档的模型。

**分派子智能体时务必显式指定模型。** 省略模型参数会隐式继承当前会话的模型——通常是最强且最昂贵的模型——这会悄无声息地使本节策略失效。

**轮次（Turn）数比单 Token 价格更关键。** 耗时与上下文成本随子智能体消耗的轮次数同步增长，而最便宜的模型在多步骤工作上往往需要 2-3 倍的轮次——总体反而更贵。对于审查者以及基于自然语言描述工作的实现者，最低应选用中档模型。只有当计划文本中已经包含完整待写代码时，实现过程才属于“转录 + 测试”：此时该实现者可选用最便宜的一档。单文件机械性修复同样适用最便宜的一档。

**任务复杂度信号（实现任务）：**
- 仅涉及 1-2 个文件且规范完整 → 低成本模型
- 涉及多个文件并带有集成考量 → 标准模型
- 需要设计判断或对代码库有全局理解 → 最强模型

## 任务循环

**同形小改动：** 当计划中列出多个分布在不同文件中的同类型小修改时，在分派前先阅读 [references/batching.md](references/batching.md)。

你粘贴到分派提示词中的一切内容——以及子智能体打印回传的一切内容——都会常驻在你的上下文中直到会话结束，并在后续每一轮被反复重读。因此，产物应通过文件路径来交接。

**等待已分派的子智能体：** 切勿用很短的超时时间去轮询等待接口，也不要陷入一次静默、无限期的死等。当你手里还有本地工作——例如更新账本、打包下一个审查包、阅读报告——继续做手头的工作；子智能体的结果会自动到达。当你真正处于空闲等待时，在平台允许的范围内分阶段进行有界等待（5 到 10 分钟），并在两段等待之间输出一行状态说明并核对活跃子智能体：列出它们的列表，追查任何已完成但未汇报的子智能体。有界等待几乎能保留长等待的全部效率，同时确保卡住或失联的子智能体能在几分钟内被发现，而不是拖到会话结束。

### 1. 分派实现者

分派前先记录 BASE（`git rev-parse HEAD`）——后续的审查包和修复轮 diff 都需要用到它。

- **任务简报（Task brief）：** 在分派实现者之前，从当前执行的工作树目录通过绝对路径运行本技能的 `bash scripts/task-brief PLAN_FILE N`——它会将计划头部（其中的 Global Constraints 对每个任务均有约束力）以及该任务的完整文本写入一个唯一命名的文件，并打印其路径。编写分派提示词时，确保简报始终是需求的唯一真相源。你的分派提示词应包含：（1）用一句话说明该任务在整个项目中的位置；（2）简报文件路径，并注明“先阅读此文件——它是你的全部需求，其中的精确数值必须原封不动使用”；（3）早期任务确立、但简报中尚未体现的接口与决策；（4）你对简报中发现的任何歧义所做的裁决；（5）报告文件路径及报告契约。精确数值（数字、魔法字符串、函数签名、测试用例）只能出现在简报中。绝不要让子智能体去读取整份计划文件。
- **报告文件（Report file）：** 按简报路径对应命名实现者的报告文件（简报 `…/task-N-brief.md` → 报告 `…/task-N-report.md`），并将其写入分派提示词。实现者将完整报告写入该文件，向你仅返回状态、提交列表、一行测试摘要以及顾虑点。
- 一份分派提示词只描述一个任务，而不是整个会话的历史。切勿把前面任务累积的摘要（如“Tasks 1-3 后的状态”）粘贴到后续分派中——曾有真实会话的分派提示词膨胀到 42k 字符，其中 99% 都是粘贴来的历史记录。全新的子智能体只需要知道它的当前任务、接触到的接口以及全局约束，仅此而已。
- 分派提示词必须包含“禁止派生子智能体”契约（已内置在实现者模板中）：实现者绝不派生子智能体——既不派生助手，更不派生审查者。审查由你在收到报告后发起。在真实会话中，工作智能体自行派生的每一个审查者，都只是把协调者本来就会分派的任务审查重复了一遍——等于每个任务白白多付了一名审查者的完整开销。
- 如果早先的任务在当前任务触及的区域挂起（parked）过某项发现，在分派提示词中附上指向该账本条目的指针。
- 从分派结果中记录该实现者的智能体身份标识——修复循环第 1-3 轮需要恢复（resume）同一名智能体。
- 切勿并行分派多个实现子智能体（会产生冲突）。

模板：[implementer-prompt.md](implementer-prompt.md)

### 2. 处理报告

实现者子智能体会返回四种状态之一。按对应方式处理：

**DONE：** 生成审查包（在当前执行的工作树目录通过绝对路径运行 `bash scripts/review-package PLAN_FILE BASE HEAD`——它会打印写入的唯一文件路径；BASE 是你在分派实现者之前记录的提交——切勿使用 `HEAD~1`，否则会悄无声息地漏掉多提交任务中除最后一个提交之外的所有改动），然后携带打印出的路径分派任务审查者。

**其他任何状态**（DONE_WITH_CONCERNS、NEEDS_CONTEXT、BLOCKED）：每次遇到时，阅读 [references/handling-reports.md](references/handling-reports.md) 并严格照办。

如果实现者提出问题——无论是在开始前还是任务中途——都应清晰完整地回答，按需补充上下文，不要催促它仓促开始实现。

### 3. 审查任务

单任务审查是针对当前任务范围的质量门禁。全面审查只在最后的整分支终审时执行一次。绝不跳过任务审查，也绝不接受缺少任一裁定结论的报告——规范符合度（spec compliance）与任务代码质量（task quality）两项结论缺一不可。实现者的自审绝不能替代任务审查；两者都必须具备。

- 以文件形式向审查者传递 diff：在当前执行的工作树目录通过绝对路径运行本技能的 `bash scripts/review-package PLAN_FILE BASE HEAD`，并将打印出的文件路径传给审查者（若当前环境没有 bash，则对同一提交范围依次执行 `git log`、`git diff --stat` 和 `git diff -U10`，重定向到一个唯一命名的文件中）。这样输出不会进入你自己的上下文，审查者也能在一次 Read 调用中看到提交列表、统计摘要和带上下文的完整 diff。务必使用你在分派实现者之前记录的 BASE——绝不要用 `HEAD~1`，那会悄悄截断包含多个提交的任务。没有 diff 文件时绝不要分派任务审查者。
- **审查者输入：** 任务审查者接收三个路径——同一份简报文件、报告文件以及审查包——外加约束当前任务的全局约束条款。
- 你交给审查者的全局约束区块，是它的注意力透镜。从计划的 Global Constraints 章节或规范文件中原封不动地抄录硬性要求：精确数值、精确格式以及组件间明确规定的关系（如“与 X 采用相同布局”、“与 Y 保持一致”）。审查者模板自身已经包含了流程规则（YAGNI、测试卫生、审查方法）——全局约束区块只放**当前项目规范**的具体要求。
- 若没有具体、针对该任务的理由，不要添加诸如“检查所有调用处”或“如果有用就跑一下竞态测试”之类的开放式指令。
- 不要要求审查者重跑实现者已经在同一份代码上跑过的测试——实现者报告中已经提供了测试证据。
- 不要替审查者预判发现——绝不要指示审查者忽略或不标记某个具体问题。如果你认为某项发现可能是误报，让审查者提出来，再在审查循环中由你裁决。如果你正在写的提示词中出现“不要标记”、“不要将 X 视为缺陷”、“最多算 Minor”或“这是计划选定的方案”——停下来：你正在预判，通常只是为了图省事躲掉一轮审查循环。

如果审查者报告了“⚠️ Cannot verify from diff”项，在将任务标为完成之前，先阅读 [references/cannot-verify.md](references/cannot-verify.md)。

模板：[task-reviewer-prompt.md](task-reviewer-prompt.md)

### 4. 修复循环

当审查报告出现规范 ❌、任何 Critical 或 Important 级别发现，或经你确认为真实缺口的 ⚠️ 项时，触发修复循环。

一旦触发，阅读 [references/fix-loop.md](references/fix-loop.md) 并严格执行。**每一轮之前都必须重新阅读一遍**，即使你在本会话前面已经读过：该文档写明了轮次上限、熔断器（breaker）以及每轮写入账本的格式，而你对它的记忆无法在上下文压缩后保留。

### 5. 完成任务

当审查结果干净通过——或在达到轮次上限后所有未决发现均已附带裁决挂起（parked）——在同一条整理账务的操作消息中向账本追加完成行：

- `Task <N>: complete (commits <base7>..<head7>, review clean)`
- 触发熔断器后：`Task <N>: complete (commits <base7>..<head7>, <K> parked)`

随后将待办项标为完成并推进到下一个任务。只要当前审查还存在既未修复、也未在上限处附带裁决挂起的 Critical/Important 问题，绝不进入下一个任务。

## 终审

当所有任务都完成后，阅读 [references/final-review.md](references/final-review.md) 并严格遵循。它规定了覆盖整个分支的终审、单轮集中修复波次（fix wave）以及收尾步骤。

## 常见合理化借口

| 借口 | 事实 |
|------|------|
| “规范符合度差不多就行” | 审查者发现了规范缺口 = 未完成。要么修复，要么在上限处裁决——没有其他出口。 |
| “我自己动手改了，省得再分派” | 协调者亲自动手修改会污染自身上下文且跳过审查。必须恢复实现者来改。 |
| “再加一轮肯定能收敛” | 超过轮次上限后继续循环不会收敛——问题出在结构层面。必须裁决并定性路由。 |
| “审查者反正还会挑出别的新毛病” | 局部复审只核验既定修复，不能漫无边际发散。在未触及代码上发现的新问题记入账本，不进入修复循环。 |
| “这条发现明显不对，我直接忽略掉” | 你只能在达到上限时做出裁决，且每条裁决都必须记入账本。严禁静默丢弃。 |
| “改动很小，跳过复审吧” | 未经审查的修复正是回归 bug 的温床。每一轮修复都必须以局部复审收尾。 |
| “审查把节奏拖慢了” | 没有审查的循环只是未经验证的空转。审查正是循环的刹车和方向盘。 |
| “记账太繁琐了” | 账本是唯一能跨过上下文压缩保留下来的状态。没有账本的协调者曾重复分派整串已完成任务。 |
| “实现者自己也叫了个审查者——白赚一层保障” | 那只是在重复审查同一份 diff；任务审查才是正式门禁。工作智能体私自派生审查者是必须指出的缺陷，不是严谨。 |

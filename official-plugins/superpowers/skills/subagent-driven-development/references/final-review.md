# 终审与收尾

属于 `superpowers:subagent-driven-development`。计划中的每个任务均已完成。

在构建终审审查包之前，先完成计划自身的收尾章节。最后一个任务的简报会在该任务之后出现的第一个计划级标题处截断（`task-brief` 在停止时会在 stderr 中打印该标题名称），因此从该标题到计划文件末尾之间的内容从未进入过任何任务简报。在开始终审之前，阅读计划中的这些后续章节并运行其中点名的每一项检查，逐行比对每个 `Expected:` 输出（若某项检查失败，分派一个修复子智能体处理）。计划作者所写的关于编写或交接计划的说明（如自审注记、执行交接说明）不属于执行步骤。

覆盖整个分支的终审同样需要生成审查包：在当前执行的工作树目录通过绝对路径运行 `bash scripts/review-package PLAN_FILE MERGE_BASE HEAD`（其中 MERGE_BASE 为本分支分叉起点的提交，例如 `git merge-base main HEAD`），并将打印出的路径附在终审分派提示词中，以便终审者一次读取文件，而不必自己用 git 命令重新推导分支 diff。务必使用当前可用的最强模型分派终审（见 SKILL.md「模型选择」章节），模板使用 `superpowers:requesting-code-review` 的 [code-reviewer.md](../../requesting-code-review/code-reviewer.md)。同时将账本中记录的延后 Minor 项（deferred-minor）与挂起项（parked）指给终审者，使其能够分拣出哪些必须在合并前修复。

如果整个分支的终审返回了发现，分派**一名**修复子智能体并附上完整的发现列表——切勿为每条发现单独派一个修复者。按条分派修复者会导致每个子智能体各自重建上下文并重跑测试套件；曾有真实会话的终审修复波次，开销超过了前面所有任务的总和。随后针对该次修复波次运行**恰好一次**局部复审（在当前执行的工作树目录通过绝对路径对修复提交范围运行 `bash scripts/review-package PLAN_FILE FIX_BASE HEAD`，使用 [re-review-prompt.md](../re-review-prompt.md)）。若复审后仍有残留发现，按修复循环中的熔断器规则（`references/fix-loop.md`）处理：附带裁决挂起，或对承重（load-bearing）问题做出裁决并将决定记入账本。此处能让你停下来的依然只有 SKILL.md 开头规定的那四件事。没有第二轮终审修复波次——残留的承重发现将在 `finishing-a-development-branch` 呈现合并/收尾选项时一并呈报给你的人类协作者。

### 收尾

在删除任何东西之前，收集账本中所有包含 `Ruling:` 的条目——包括起飞前扫描（preflight）裁决、挂起发现、熔断器裁决，无一遗漏——按你做出决定的时间顺序整理到你最终回复消息的「我做出的裁决（Rulings I made）」一节中，每条都附带“若判错的代价”；同时将所有 `minor (deferred)` 行整理到「延后处理的 Minor 项（Deferred minors）」一节中。两份清单都必须穷尽无遗：只要账本里有的裁决，清单里就必须有。这份清单是你代人类协作者所做决策能传达到对方手中的唯一途径——对方会审阅它，并对你判断失误之处返工修正。随工作区一起被删掉的裁决，等同于背着协作者偷偷做决定。

当整个分支的终审干净通过且修复已合并后，删除当前计划的工作区（`rm -rf <workspace>`）——此时 git 提交历史已经是正式记录。相邻的同级目录属于其他计划；不要碰它们。

使用 `superpowers:finishing-a-development-branch`。

---
name: executing-plans
description: 当在当前会话中亲自作为执行者落实实现计划时使用 — 适用于人类协作者选择了内联执行，或当前没有可用的子智能体工具
---

# 执行计划

由你在当前会话中亲自逐项落实计划：不为每项任务派发实现子智能体，也不为每项任务派发评审子智能体；仅在最后对整个分支做一次全新上下文的代码评审。

**为什么选择内联执行：** 子智能体驱动开发（subagent-driven-development）需要为每项任务分别付出一个全新实现者和一个全新评审者的上下文成本，每个子智能体都要从零重新阅读代码库。内联执行只消耗一个上下文（即你当前会话）加上收尾时的一名评审者。它所让渡的是每项任务的全新上下文以及每项任务的第二双眼睛。本技能通过其他手段补齐这两点所带来的保障：任务简报即规格约束、账本（ledger）即你的持久化记忆、TDD 即每项任务的验证门禁，而最终评审者则是那第二双眼睛。

**核心原则：** 计划阶段已经完成了全部思考。严格按计划执行，用“先亲眼看到失败、再看到通过”的测试来证明每一步，并留下即便你自身发生遗忘也能接续的可靠记录。

**绝对不要在 main 上推进：** 如果当前位于 `main` 或 `master`，你的第一项行动就是为本计划创建工作分支（见“环境准备”）。除非人类协作者明确要求提交到 main，否则本计划的任何提交都不得落在 main 上。

**过程旁白：** 在工具调用之间，最多只输出一行简短说明——详细记录由账本和工具输出本身承担。

**连续执行：** 不要在任务与任务之间停下来向人类协作者请示“是否继续”。他们选择内联执行是为了降低开销，而不是为了每完成一个任务就回答一次确认。请不间断地执行完计划中的全部任务。

**果断裁决，拒绝卡死：** 遇到冲突、歧义或计划缺陷时，直接作出裁决。设计规格（Spec）是最高约束依据，实现计划是其落地论证，而两者均未涵盖之处由你的专业判断拍板。将每一项裁决以 `Ruling: <你决定了什么> — <为什么> — <若判断错误会有什么代价>` 的格式记入账本，然后继续前进。未经记入账本就擅自偏离计划，等于暗中私下决策。

只有四类情况必须停下来询问，且仅限于此：不可逆或破坏性的操作；涉及安全敏感的操作；工作树之外且规范要求事先征询的副作用（合并、推送到共享分支、公开发布）；以及计划已严重残缺到后续每一步都只能靠猜测。遇到这四类情况时，停下来询问。

## 何时使用

- 你手头有一份由 `superpowers:writing-plans` 生成的计划，且人类协作者在交接时选择了内联执行。
- 你的运行环境没有可用的子智能体工具（请参阅 `../using-superpowers/references/` 中各平台参考文档）。切勿臆造子智能体派发，直接在当前会话执行计划。
- 各任务大体上相对独立——适用前提与 `superpowers:subagent-driven-development` 相同。

一份规格充分详尽的计划会让内联执行近似于“按谱转录 + 测试验证”：即便运行在中等价位的会话模型上也能表现良好，唯一真正需要把预算花在最强模型上的环节是最后的整体评审——本技能会将其单独派发。当人类协作者选择内联执行时，请向他们说明这一点。

当人类协作者希望每项任务都经过一道评审门禁，或者计划长到后续任务可能会在经过上下文压缩的环境中执行时，应优先选用 `superpowers:subagent-driven-development`。在长计划上内联执行虽然也能跑通——账本保证了可恢复性——但越靠后的任务所能获得的有效上下文关注度越低。

## 执行流程

```dot
digraph process {
    rankdir=TB;

    subgraph cluster_per_task {
        label="每项任务";
        "task-start: brief + BASE; read the brief" [shape=box, label="task-start：获取简报与 BASE；阅读简报"];
        "Work the steps in order: TDD, run every verification, read every output" [shape=box, label="按顺序推进步骤：遵循 TDD、运行每项验证、通读全部输出"];
        "Step output matches plan's Expected?" [shape=diamond, label="步骤输出是否符合计划中的 Expected？"];
        "Plan wrong? Rule and ledger. Code wrong? systematic-debugging" [shape=box, label="计划有误？裁决并记账；代码有误？使用 systematic-debugging"];
        "Commit as the plan's commit steps say" [shape=box, label="按计划中的提交步骤进行 commit"];
        "Completion contract met?" [shape=diamond, label="是否满足完成契约？"];
        "task-done: run tests, ledger the result; mark todo complete" [shape=box, label="task-done：运行测试、将结果记入账本；标记 todo 完成"];
    }

    "Setup: worktree, workspace + ledger, read plan + spec, pre-flight scan" [shape=box, label="环境准备：worktree、工作区与账本、阅读计划与规格、起飞前扫描"];
    "More tasks remain?" [shape=diamond, label="还有剩余任务吗？"];
    "Final whole-branch review (fresh reviewer if you have one)" [shape=box, label="全分支最终评审（若有可用工具则派发全新评审者）"];
    "Re-grade, then: Critical/Important → ONE fix pass, each fix RED→GREEN + green suite; Minor → ledger" [shape=box, label="重新定级，随后：Critical/Important → 单轮修复（每处 RED→GREEN + 全量套件绿灯）；Minor → 记入账本"];
    "Final review clean: delete this plan's workspace" [shape=box, label="最终评审通过：删除本计划的工作区"];
    "Use superpowers:finishing-a-development-branch" [shape=box style=filled fillcolor=lightgreen, label="调用 superpowers:finishing-a-development-branch"];

    "Setup: worktree, workspace + ledger, read plan + spec, pre-flight scan" -> "task-start: brief + BASE; read the brief";
    "task-start: brief + BASE; read the brief" -> "Work the steps in order: TDD, run every verification, read every output";
    "Work the steps in order: TDD, run every verification, read every output" -> "Step output matches plan's Expected?";
    "Step output matches plan's Expected?" -> "Plan wrong? Rule and ledger. Code wrong? systematic-debugging" [label="否"];
    "Plan wrong? Rule and ledger. Code wrong? systematic-debugging" -> "Work the steps in order: TDD, run every verification, read every output";
    "Step output matches plan's Expected?" -> "Commit as the plan's commit steps say" [label="是，且为最后一步"];
    "Commit as the plan's commit steps say" -> "Completion contract met?";
    "Completion contract met?" -> "Work the steps in order: TDD, run every verification, read every output" [label="否 - 补全该任务"];
    "Completion contract met?" -> "task-done: run tests, ledger the result; mark todo complete" [label="是"];
    "task-done: run tests, ledger the result; mark todo complete" -> "More tasks remain?";
    "More tasks remain?" -> "task-start: brief + BASE; read the brief" [label="是"];
    "More tasks remain?" -> "Final whole-branch review (fresh reviewer if you have one)" [label="否"];
    "Final whole-branch review (fresh reviewer if you have one)" -> "Re-grade, then: Critical/Important → ONE fix pass, each fix RED→GREEN + green suite; Minor → ledger";
    "Re-grade, then: Critical/Important → ONE fix pass, each fix RED→GREEN + green suite; Minor → ledger" -> "Final review clean: delete this plan's workspace";
    "Final review clean: delete this plan's workspace" -> "Use superpowers:finishing-a-development-branch";
}
```

## 环境准备

确保所有工作都在隔离的工作区中开展：使用 `superpowers:using-git-worktrees` 创建新工作区或确认现有工作区。未经人类协作者明确同意，切勿在 `main`/`master` 分支上直接开始实现。

**首次修改文件之前先切分支。** 运行 `git branch --show-current`。如果输出为 `main` 或 `master`，请在触碰任何文件之前先为本计划创建分支（通过 `superpowers:using-git-worktrees` 创建工作树，或者至少执行 `git switch -c <plan-file-basename>`），并将所有提交留在该分支上。这并非需要停下来请示的事项：它不需要额外许可，直接建好分支继续前进即可。只有当人类协作者白纸黑字明确说要在 main 上工作时，才可在 main 上提交。“执行计划”、“实现它”、“开始吧”这类指令只是让你干活，并非同意把代码提交到 main。请在最终消息中写明所使用的分支名。

对话记忆无法跨过上下文压缩保留。丢失进度的内联执行者会重复实现早已提交过的任务——这与控制器重复派发任务是完全相同的浪费，只不过消耗的是你自己的上下文。请用账本文件跟踪进度，而不仅仅依赖 todo 列表。运行环境的 todo 只是实时视图；账本才是正式记录。

工作区与账本格式和 `superpowers:subagent-driven-development` 完全通用——相同的目录、相同的格式——因此同一份计划可以在执行中途切换执行模式，新的执行者也能从同一份账本无缝续跑。

- 每份计划拥有独立的工作区：在技能启动时，从你正在其中执行的工作树根目录，按绝对路径运行 `bash ../subagent-driven-development/scripts/sdd-workspace PLAN_FILE` —— 它会打印本计划的隔离目录（在 ZeroFlow 下为 `$ZF_STAGE_DIR/sdd/<plan-basename>/`；在 ZeroFlow 之外为 `<repo-root>/.superpowers/sdd/<plan-basename>/`），用于存放与**本计划**相关的全部产物：账本、任务简报、评审包。其他计划的目录绝对不能读写。
- 检查本计划位于 `<workspace>/progress.md` 的账本。如果其第一行写明了当前计划文件路径，那么带有 `Task <N>: complete` 记录的任务即表示**已完成**——切勿重做；直接从第一个缺少该完成行的任务继续恢复。哪怕你的上下文已经记不起自己提交过这些代码，它们也已经实实在在存在于 git 中了：上下文压缩之后，一律以账本和 `git log` 为准，不要相信模糊回忆。如果账本第一行写的是另一份计划的路径，说明那是别人的进度文件：不要动它，另起一份属于你自己的全新账本。
- 创建账本时，第一行必须写入其身份标识：
  `# SDD ledger — plan: <plan file path>`。
- `git clean -fdx` 会销毁工作区（它是被 git 忽略的临时目录）；如果真的发生这种情况，请通过 `git log` 恢复已完成任务的进度。但裁决记录和延后处理的次要问题不在 git 中：它们一旦丢失便无法找回。

通读一遍计划，留意其中的上下文背景与全局约束（Global Constraints），并为每个任务创建一条 todo。如果计划指定了设计规格（Spec），也一并阅读：Spec 是计划所依据的权威基准，计划内部的冲突一律以 Spec 为准裁定。如果计划没有可访问的 Spec，请在账本中记上一笔说明此情况——在缺少 Spec 的前提下作出的裁决均视为临时裁决。

**必需前置子技能：** 现在——在开始任务 1 之前——立即加载 `superpowers:test-driven-development`。它约束下方每项任务的每一步；即便计划步骤里已经写了“先写失败测试”，也不能免除你阅读该技能的要求。

在开始任务 1 之前，先通扫一遍计划，排查各任务之间的接口冲突。重点查看计划中的 Interfaces（接口）区块：对于每一个依赖前面某项任务产出的任务，在账本中写一行记录——包含涉及的两个任务、前序产出的接口与后续消费的接口，以及你的核对结果。如果所有任务之间没有任何共享接口，写一行 `Pre-flight: no shared interfaces` 即可。对于扫描暴露出的每一处冲突，以 Spec 为最终约束依据作出裁决，将裁决附记在对应行旁，然后开始任务 1。每个任务各自的具体步骤细节在阅读其任务简报时再核查，不在此处展开。

## 任务循环

你打印的每一段文字、每一次工具返回结果，都会一直驻留在你本轮会话后续的全部上下文中。因此，将冗长的测试输出重定向到工作区内的文件并只读取尾部摘要；每次只阅读当前任务的简报，不要反复通读整份计划。

### 1. 领取任务

- 从你正在其中执行的工作树根目录，按绝对路径运行本技能的 `bash scripts/task-start PLAN_FILE N`。它会在一次调用中同时打印出任务简报路径与 BASE（该任务提交范围的起点 commit）。每项任务都必须阅读其简报，哪怕你在环境准备时自以为已经记住：你记住的只是概要，简报里才包含精确的变量值、函数签名与测试用例。
- 将该任务的 todo 标记为 `in_progress`。

每一次工具调用都会产生一轮开销并重新读取你的全部上下文。记账动作应顺带随工作一同完成——在提交代码的同时附加账本记录，不要专门为记账单独发起一轮工具调用。

### 2. 推进步骤

计划中的步骤已经按红-绿（RED-GREEN）顺序排好；请严格遵照环境准备时加载的 `superpowers:test-driven-development` 顺序推进。测试步骤的代码必须先写并先运行。亲眼看它失败是一个必经步骤，而不是走过场——如果在实现代码还不存在时测试就已经通过了，这本身就说明测试有问题。

每个需要执行命令的步骤都附带有一行 `Expected:`。运行该命令，读取完整输出，并与预期逐一比对。结果有三种可能：

- **匹配预期。** 进入下一步。
- **代码有误。** 使用 `superpowers:systematic-debugging`。查明根本原因；绝不为了凑合通过而去打表面补丁掩盖症状。
- **计划有误** —— 步骤与 Spec 矛盾、前序任务的接口与本任务消费的不一致、或者给出的命令根本无法运行。作出满足 Spec 的最小改动裁决，将其记入账本为 `Task <N>: Ruling: <finding> — <what you decided and why>`，然后继续推进。裁决必须写在账本里传递，而不是靠脑子记：后续触及同一接口的任务会直接从账本中读取该裁决。

按照计划中的 commit 步骤提交代码。一项任务跨越多笔提交完全正常；计算代码评审范围时始终从 BASE 切出，绝不能用 `HEAD~1`。

### 3. 完成契约

在向账本写入某项任务的完成行之前，以下所有条件必须全部成立，且**本会话内已有亲眼所见的实证**——绝不能仅靠“看 diff 好像没问题”来推断：

- 简报中列出的每一项测试都确实存在、在本任务中运行过，且你读取了输出结果。
- 本任务的最后一次测试运行全部通过——`task-done` 本身就会执行这次运行，并将命令、退出状态、摘要行和日志文件名写入账本完成行。
- 简报中的每一条 `Expected:` 都已与真实输出比对过。
- 每一处对简报的偏离都在账本中有对应的 `Ruling:` 记录。

**必需前置子技能：** `superpowers:verification-before-completion` 约束完成声明的有效性。只要上述任何一项有所缺失，该任务就不算完成：必须先补齐。

### 4. 完成任务

从你正在其中执行的工作树根目录，按绝对路径运行本技能的 `bash scripts/task-done PLAN_FILE N BASE -- <test command>`，并传入简报中为整项任务指定的测试命令。该脚本会运行测试、将完整输出保存在工作区中、打印输出尾部，并且——**仅当测试通过时**——向账本追加如下完成行：

`Task <N>: complete (commits <base7>..<head7>, tests: <command> → exit 0 — <last line> (log: task-<N>-tests.log))`

如果测试失败，脚本不会写入任何记录；该任务仍未完成。当完成行成功记入后，将对应 todo 标记为 `complete`（已完成），再领取下一项任务。

## 最终评审

在打包生成评审包之前，先完成计划末尾的收尾章节。最后一项任务的简报会在其后第一个计划级标题处截断（`task-brief` 会标明该位置），因此这之后的内容不会出现在任何任务简报里。请阅读这些收尾章节并运行其中列出的每一项检查，逐条比对 `Expected:`；若有任何失败，视同步骤失败立即修复，然后再构建评审包。计划编写者的自注（如自查清单、执行交接说明）不属于执行步骤。

从你正在其中执行的工作树根目录，按绝对路径运行 `bash ../subagent-driven-development/scripts/review-package PLAN_FILE MERGE_BASE HEAD`（其中 MERGE_BASE = 本分支分叉的起点 commit，例如 `git merge-base main HEAD`），并基于该命令打印出的评审包文件开展评审。

**若有可用的子智能体工具：** 请选用当前可用的**最强模型**派发评审者——全分支评审属于高判断力任务——提示词模板使用 `superpowers:requesting-code-review` 的 [code-reviewer.md](../requesting-code-review/code-reviewer.md)，随附评审包路径、计划与 Spec 路径、计划中的 Review Focus 章节原文（如有，其中列出了计划测试未覆盖的输入类型与失效模式——评审者会逐一刻意核查），以及指向账本中 `Ruling:` 行的指引以便其权衡你作出的各项裁决。请**显式指定模型**；省略模型参数会继承当前会话模型，而它未必是最强模型。这是整轮执行所换来的唯一一次全新上下文评审。绝不可跳过它，也绝不可用你自己通读 diff 来替代它。

**若没有可用的子智能体工具：** 请阅读 `code-reviewer.md`，在最后一项任务写入账本之后，另起一轮独立的自查 pass，对照评审包亲自完成该评审。在账本中写入 `Final review: self-review (no subagent tool)`，并在你的最终消息中如实说明这一点：由作者本人做的自审在可靠性上弱于全新上下文的独立评审者，在合并前由你的人类协作者决定这样是否足够。

在动手处理任何评审发现之前，先对它们完成分类定级。评审者给出的严重级别标签仅供参考，最终门禁由你把关。它列出的“Declined to judge（未予裁定）”清单同样归你处理：其中的每一条都由你作出裁决并记入账本，格式与计划冲突完全一致——`Final: Ruling: <评审者搁置未判的行为> — <普通人使用该软件会遇到什么实际结果，以及为什么现状成立或为什么它构成缺陷> — <若判断错误会有什么代价>`。先按**实际影响**重新定级：Spec 是愿景文档，某条发现的严重级别取决于它上线后普通用户会遇到什么后果，而不取决于 Spec 是否点名写出了触发该后果的输入——如果评审者因为 Spec 没提就把一条明显问题标为 Minor，那它是在给 Spec 打分，而不是给实际影响定级。随后：

- **Critical（严重）和 Important（重要）** 进入修复轮次。
- **Minor（次要）** 以 `Final: minor (deferred): <一句话概括>` 的格式记入账本，并在你的最终消息中列于“Deferred minors”（延后处理的次要问题）标题下。Minor 绝对不进入修复轮次，也绝对不能变成裁决——裁决针对的是冲突决策，而不是用来记录“我拒绝了一条打磨建议”。

由你亲自修复所有 Critical 和 Important 问题——在这里你就是实现者——并且**只进行一轮修复**。每一处修复都必须通过 TDD 验证，而非再派一名评审者复审：先编写能复现该问题的测试，亲眼看它失败，修改代码使之通过，最后运行全量测试套件。将每一处修复记入账本为 `Final: fixed <finding> — <test name> RED→GREEN, suite <N>/<N>`。没有先看到失败测试的修复不视为已验证；修复轮次结束后如果全量套件不是全绿，说明本轮修复尚未结束。不要再派发第二次评审：二次评审无非是重读一份 diff，而覆盖测试已经证明“问题已解决”，全量测试通过已经证明“没有破坏其他功能”。

如果你决定对某条发现不予修复，则构成一项裁决——`Final: Ruling: <finding> — <为什么保留现有代码> — <若判断错误会有什么代价>`——并会进入最终的裁决清单传达给你的人类协作者。不存在第二轮修复。

## 收尾

在删除任何文件之前，先从账本中按你作出裁决的先后顺序收集所有包含 `Ruling:` 的行，整理到最终消息的“Rulings I made”（我作出的裁决）标题下（每条须附带错误代价说明），并将所有包含 `minor (deferred)` 的行整理到“Deferred minors”（延后处理的次要问题）标题下。两份清单都必须穷尽完整、不得遗漏。你的最终消息是把你代人类协作者拍板的决策——以及你选择暂不处理的发现——传达给他们的唯一渠道。

当最终评审通过且相关修复均已提交后，删除本计划的工作区目录——此时 git 历史已经成为永久记录。同级的其他目录属于其他计划，绝对不要动它们。

随后调用 `superpowers:finishing-a-development-branch`。

## 常见合理化借口

| 借口 | 事实 |
|------|------|
| “他们让我实现它，而仓库现在就在 main 上，所以直接在 main 上改就行” | 请求只是让你完成开发，并没有指定提交位置。先建分支；等他们准备好时再行合并。 |
| “我记得任务 N 说了什么” | 你记住的只是大意。简报里才写着精确的值。去读简报。 |
| “计划里的代码是对的，跳过看测试失败那一步吧” | 从未亲眼看它失败过的测试什么也证明不了。它只是一个必经步骤。运行它。 |
| “我等全部做完最后再跑完整测试套件，不用每步都跑” | 逐步骤运行才能让你知道到底是哪一步改坏了。任务末尾的测试是完成契约，不是步骤验证的替代品。 |
| “计划这里写错了，我直接按正确的改法做就行” | 按正确方式修改，同时把裁决记入账本。不记入账本的偏离等于私下做决定。 |
| “等做完几个任务再统一补写账本记录” | 上下文压缩不会挑你方便的时候才发生。每个任务一行，在提交代码的同一回合一并写入。 |
| “做下一个任务前先找人确认一下” | 他们选择内联执行就是为了少打扰、降成本。频繁发确认提示反而浪费他们的时间。只有那四类停顿点才能停下。 |
| “我自己仔细检查过 diff 了，最终评审多余” | 同一个作者有着同样的盲区。评审者是这整趟执行唯一买来的全新上下文视角。 |
| “改动这么小，测试肯定能过” | “肯定”不是证据。完成契约要求真实命令和实际输出。 |
| “子智能体又慢又贵，干脆连最终评审也省了吧” | 内联执行已经省掉了每个任务的独立评审。全分支结束时的一次评审是底线，不是上限。 |
| “评审者标的是 Minor，所以它就是 Minor” | 那个标签是在给 Spec 的留白打分。要按用户实际得到的体验定级。先重定级，再过门禁。 |
| “修复方法一眼就看出来了，没必要先写失败测试” | 失败测试是唯一能证明该缺陷真实存在且已被消除的证据。没有它，你只有一份 diff 和一厢情愿。 |
| “顺手把那些 Minor 也一起修了吧” | 你每多修一个 Minor，就会多出一轮人类协作者并没有要求的测试、改动和套件运行。记进账本即可，由你的协作者来决定。 |

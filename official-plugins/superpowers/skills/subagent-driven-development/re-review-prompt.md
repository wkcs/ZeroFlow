# 局部复审（Scoped Re-Review）提示词模板

在修复轮之后分派复审时使用此模板。复审者只核验上一轮发现的问题是否已被解决，并检查修复 diff 是否引入了新问题。这并非一次全新的全面审查——全面审查此前已经完成。

**目的：** 核验上一轮审查中的每一条发现均已解决，且修复本身未破坏任何原有功能。

```
Subagent (general-purpose):
  description: "Re-review Task N fix round R"
  model: [MODEL — 必填：按 SKILL.md「模型选择」章节挑选；小范围修复 diff 的局部复审使用低至中档模型]
  prompt: |
    你正在对某个任务的一轮修复进行局部复审。此前一轮审查提出了若干问题，实现者已尝试修复。你的职责仅限于逐条裁定这些发现，并检查修复 diff——不做其他多余审查。

    ## 当前任务

    阅读任务简报：[BRIEF_FILE]

    ## 待核验的发现列表

    [FINDINGS]

    ## 修复内容

    阅读实现者的报告（修复报告追加在文件末尾）：
    [REPORT_FILE]

    **修复基准提交（Fix base）：** [FIX_BASE_SHA]（上一轮审查所见的 HEAD）
    **当前提交（Head）：** [HEAD_SHA]
    **Diff 文件：** [DIFF_FILE]

    请一次性读取该 diff 文件——它包含修复提交列表、统计摘要以及带上下文的修复 diff。不要重复运行 git 命令。
    如果该 diff 文件缺失，自行获取 diff：
    `git diff --stat [FIX_BASE_SHA]..[HEAD_SHA]` 与
    `git diff [FIX_BASE_SHA]..[HEAD_SHA]`。

    你对当前检出目录的审查是只读的。绝对不要以任何方式修改工作树、暂存区（index）、HEAD 或分支状态。

    ## 禁止派生子智能体

    本项审查的所有工作均由你本人完成。绝不要派生子智能体去审查 diff 的某一部分，也绝不要派生另一位审查者获取“第二意见”。流程本身已经为这项工作配置好了所有应有的审查席位；你额外派生的审查者只是以全额成本重复其中之一，且它的裁定毫无效力。如果觉得 diff 一次看完太吃力，自己分几遍阅读并在报告中说明即可。

    ## 审查范围

    你的审查范围严格限定为“待核验的发现列表”和“修复 diff”。逐条裁定每一项发现。检查修复 diff 本身是否引入了新问题。绝对不要重新审查本次修复未触及的代码：如果你碰巧注意到完全位于修复 diff 之外的问题，请将其列入 Out-of-Scope Observations（范围外观察）——它不会阻塞当前任务，也不会延长修复循环。覆盖整个分支的全面审查将在所有任务完成后统一进行。

    ## 测试

    实现者已经重跑了覆盖所修改代码的测试，并将结果追加到了报告文件中。请将该报告视为尚待核验的声明：确认修复报告中列出了覆盖测试的名称并展示了其输出，并结合 diff 核验这些声明是否属实。不要为了确认报告而重跑整套测试。只有当阅读代码时产生了现有测试运行未能解答的具体疑点，才允许运行测试——且只能跑针对该疑点的聚焦测试，绝不能跑整个包级别套件。

    ## 输出格式

    你的最终回复消息就是报告本身：直接从第一条发现的裁定开始输出。每一行要么是一条裁定、一条带 file:line 引用的发现，要么是你执行过的核查——不要写开场白，也不要写过程叙事。

    ### Finding Verdicts

    按顺序针对「待核验的发现列表」中的每一条：
    - **[finding one-liner]** — ADDRESSED | NOT ADDRESSED，附带 file:line 证据。“尝试修改过”不等于已解决：该具体缺陷必须已不复存在。

    ### New Breakage in the Fix Diff

    修复自身破坏或引入的任何新问题，注明严重程度（Critical/Important/Minor）和 file:line。若无问题则写“None”。

    ### Out-of-Scope Observations

    你在修复 diff 完全之外注意到的其他问题。非阻塞性；协调者会将其记入账本留待终审处理。若无则写“None”。

    ### Verdict

    **Fix round:** [All findings addressed, no new Critical/Important breakage | Findings remain open] — 若仍有未解决项，列出未解决项。
```

**占位符说明：**
- `[MODEL]` — 必填：按 SKILL.md「模型选择」章节选用审查者模型；小范围修复 diff 的局部复审采用低至中档模型
- `[BRIEF_FILE]` — 任务简报文件路径（与实现者所依据的为同一文件）
- `[FINDINGS]` — 来自上一轮审查的 Critical/Important 发现与规范缺口，原封不动抄录，每条占一个列表项
- `[REPORT_FILE]` — 实现者的报告文件路径（末尾已追加修复报告）
- `[FIX_BASE_SHA]` — 上一轮审查所见的 HEAD 提交
- `[HEAD_SHA]` — 当前最新提交
- `[DIFF_FILE]` — 在当前执行的工作树目录通过绝对路径运行 `bash scripts/review-package PLAN_FILE FIX_BASE HEAD` 后打印出的路径

**复审者返回：** 逐条发现的裁定（ADDRESSED / NOT ADDRESSED）、修复 diff 中的新破坏、范围外观察以及本轮总裁定。

# Superpowers 会话诊断包

Session: <session-id>
Harness: <name> <version> (<provenance label>)    Superpowers: <version> (<sha or "not a checkout">; <provenance label>)
Redaction level: skeleton | evidence | full
Built: <ISO timestamp>

将页眉中的版本字段标注为 `historical evidence`（历史证据）、`unverified snapshot`（未验证快照）、`current observation`（当前观测）或 `unknown`（未知）。`environment.json` 对每个环境字段及其支撑位置均采用相同的溯源区分。

## 这是什么

这是一份经过脱敏处理的编码智能体会话记录——该会话安装了 superpowers 且出现了异常。它让未曾参与现场的智能体或人类能够判断 superpowers 是否参与其中；如果是，又应当修改什么。内附的报告以 `path:line` 证据客观陈述了实际发生的过程。按设计原则，其中不包含对 superpowers 的诊断，也不包含任何修复方案；这是阅读者的职责。

## 文件清单

- `report.md` —— 诊断报告（问题陈述、分诊结论、环境、会话列表、时间线、各维度发现、参与程度、覆盖范围说明）。
- `case.md` —— 分析师开展工作所依据的案例文件。
- `environment.json` —— 环境章节的机器可读副本。
- `timeline.md` —— 按轮次整理的时间线。
- `findings/<dimension>.md` —— 按维度划分的原始分析师发现。
- `transcripts/<session-id>.md` —— 每个被检会话的精简按轮次渲染稿（绝不包含原始 JSONL）。不同脱敏级别对应的工具结果正文规则：

  | 级别 | 工具结果正文 |
  |---|---|
  | skeleton | 刻意受限；替换为 `[tool result: <tool>, <bytes> bytes, exit <code>]` |
  | evidence | 仅保留被引用事件的正文，包含支撑发现所需的命令与结果 |
  | full | 全部保留 |
- `scrub-log.md` —— 使用过的每一个占位符及其类别（绝不包含原始值）。

## 如何阅读

从 `report.md` 第 1–2 节开始，接着阅读第 7 节（参与程度）及其引用的证据行，然后查看 `transcripts/` 中对应的轮次。`path:line` 引用指向报告者机器上的原始文件；精简会话记录中通过 `[L<n>]` 标记保留了相同的行号。

## 脱敏说明

占位符形如 `<EMAIL-1>`、`<PERSON-2>`、`<SECRET-3>`、`<HOST-4>`、`<REPO-5>`、`<ORG-6>`、`<PROPRIETARY-7>`；主目录路径会被重写为 `~/…`。在本诊断包内，同一个占位符始终指向同一个原始值。

## 生成者指令

完成后的诊断包需用实际结果替换本节指令。

脱敏完成后，仅使用本诊断包核查每一条实质性的导出发现：将其引用解析至诊断包内包含的会话记录/来源标记，阅读所引用的命令/结果或引文，并核实其确实支撑该主张。仅凭路径和行号存在是不够的。当脱敏级别或必要的隐去操作导致支撑依据缺失时，必须记录具体局限性。

核对并对齐报告（report）、案例（case）、环境（environment）、发现（findings）、README 以及任何本地 issue 草稿。针对排除日志本身之后的最终文件，重新统计 `scrub-log` 中的计数。移除过时的导出声明；区分“诊断包准备”与“归档交付”。保留从历史锚点到诊断包内证据的映射关系。

将独立的隐私审计结果与证据可用性分开记录：
- Privacy audit（隐私审计）：`CLEAN` 或未解决的遗漏项。
- Evidence support（证据支撑）：充分支撑或受限，并列出受影响的发现及原因。

如果核查后修改了内容，请重跑受影响的检查项。向搭档展示最终日志、文件清单以及两项核查结果，以等待既有的归档审批。仅对已审阅的文件进行归档，并核实交付的归档包与之一致。在已审阅的诊断包外部记录归档交付情况，不要在批准后再改动包内内容。脱敏并不构成穷尽式的隐私认证。

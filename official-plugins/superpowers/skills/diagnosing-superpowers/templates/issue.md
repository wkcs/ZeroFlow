Title: <skill or symptom>: <one-line observable> (<harness>)

- [x] 我已搜索现有 issue，确认这不是重复问题（searched: <通用症状检索词 — 不包含路径或仓库名>; closest: <#n title, or "none">）

## Who's filing this report? (required)

<本会话的模型与 harness>，代表 <搭档希望使用的署名，或 "my human partner"> 提交，其诉求为：“<来自本次会话、触发本次诊断或该 issue 的已脱敏请求>”

## Human-authored summary (required, under 200 words)

<由你的搭档用自己的话描述哪里出了问题以及原本应该发生什么，按原样粘贴。请向搭档索取这段话；此处若为占位符，则表明该 issue 尚未准备好提交。如果搭档写得太长，请请他们自行精简，而不要代为改写其措辞。>

## Environment (required)

| Field | Value | Provenance / supporting evidence |
|-------|-------|-------------------------------|
| Superpowers version | <version> (<sha or "not a checkout">) | <historical evidence / unverified snapshot / current observation / unknown>; <location> |
| Harness (Claude Code, Cursor, etc.) | <harness> | <label>; <location> |
| Harness version | <version> | <label>; <location> |
| Your model + version | <model ids seen> | <label>; <location> |
| All plugins installed | <list> | <label>; <location> |
| OS + shell | <os version>, <shell> | <label>; <location> |

## Is this a Superpowers issue or a platform issue?

- [ ] 我已确认在未安装 Superpowers 的情况下不会出现此问题

我如何验证在没有 Superpowers 时该问题不会复现：
<"Not tried"，或你的搭档在未安装 superpowers 时运行了什么以及发生了什么；如果该次运行留下了会话记录，附上其 session id。仅当会话记录显示问题确实未再复现时，才勾选上方复选框。>

涉及可能性的证据见下文；这并不等同于确定因果关系。

## What happened?

<问题陈述，随后是分诊结论，并将所有 `path:line` 引用改写为 `transcript line <n>`。>

## Steps to reproduce

1. <首条人类提示词，已脱敏>
2. <引出问题的各轮次，每轮一行>
3. <可观测到的异常现象>

## Expected behavior

<来自问题陈述中的预期行为>

## Actual behavior

<来自分诊结论中的实际行为>

## Debug log or conversation transcript

Session id(s): <ids>. Delivered local archive: <yes (redaction level: <level>)
| none built>. Attached bundle: <no claim; attach only after approval>.
Superpowers involvement per the diagnosis report: <possible | likely>, with
evidence at <transcript lines>. This report does not propose a fix.

---
使用 `diagnosing-superpowers` 技能提交。提交者使用的模型与 harness 见“Who's filing”；被诊断会话的模型、harness、版本与插件见 Environment 表格。

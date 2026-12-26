---
name: diagnosing-superpowers
description: 当 superpowers 会话出现异常且人类搭档想查明原因时使用——包括重复工作、忽略计划、受阻卡顿、结果不佳、技能未触发、“耗时太长”、“为什么这么贵”、“它在干什么”——或需要在任意 harness 上针对当前会话或通过 ID 或路径指定的过往会话为 superpowers 维护者构建缺陷报告时使用。
---

# 诊断 Superpowers（Diagnosing Superpowers）

## 概述

与你的人类搭档共同定位会话中出了什么问题，读取磁盘上的会话记录，并基于证据汇报实际发生了什么。你只负责汇报事实，不负责诊断 superpowers 本身。由分诊该诊断包（bundle）或 issue 的人员来决定 superpowers 是否需要改动。

**核心原则：** 每条发现（finding）都必须引用 `path:line`。没有引用，就没有发现。所有数字都必须来自会话记录或你实际运行过的命令，绝不凭记忆臆测。

## 工作流

为每个步骤创建一个待办事项。步骤 5–7 仅在满足其声明的触发条件时执行。

1. **问题受理（Problem intake）。** 每次只提一个问题，直到你能写出一段问题陈述，明确指出涉及的会话、轮次范围（若已知）、搭档的预期、实际发生的情况，以及搭档关注的可观测指标（墙钟耗时、token 消耗、重复操作、某一具体操作）。“耗时太长”只是抱怨，不是问题陈述。记录本次目标是否为提交 superpowers 缺陷报告。
2. **定位会话（Locate）。** 使用 `references/session-discovery.md` 将每个会话解析为经过验证的绝对文件系统路径。通过引用其首条提示词与时间戳来确认过往会话，列出每一个被你排除的候选会话及其排除原因，并创建工作区目录——在 ZeroFlow 下为：`$ZF_STAGE_DIR/diagnosing/<flow_id>/`（从 `zf journal summary`、`zf journal spans` 以及 `zf journal export` / `.zeroflow/flows/<flow_id>/journal/` 读取轨迹数据）；在 ZeroFlow 之外为：`~/.superpowers/diagnosing-superpowers/<session-id>/`——将该路径告知你的搭档，并在该目录下填写 `templates/case.md`，遵循其中关于环境与技能观测记录的溯源规则。
3. **分诊排查（Triage）。** 自己先通读所报告问题附近的区域。随后按维度并行派发分析师子智能体（analyst subagent），每个子智能体分别传入案例文件（case file）路径、`prompts/analyst-common.md`，以及 `prompts/` 下的一个维度提示词文件：`skill-timeline.md`、`plan-adherence.md`、`repeated-work.md`、`stumbles.md`、`quality-evidence.md`、`request-conflicts.md`、`cost-and-time.md`。当会话记录较长时，按轮次范围对维度进行拆分。丢弃任何未附带 `path:line` 引用的返回发现。
4. **生成报告（Report）。** 按顺序填写 `templates/report.md` 的每一个章节，将其写入工作区，向搭档展示并给出文件路径。核查所引用内容实际证明了什么，并保留支撑结论的案例依据；符号链接（symlink）别名不算作冗余副本。
5. **GitHub issues** —— 当报告第 7 节判定为 `possible` 或 `likely`，或你的搭档提出要求时执行。按照 `references/github-issues.md` 搜索 open 和 closed 状态的 issue；展示匹配项并建议在最接近的 issue 下评论，或者填写 `templates/issue.md`。在将任何草稿写入工作区之前，按照 `references/redaction-policy.md` 对其进行脱敏，展示确切文本，且仅在获得批准后发布。`gh` 无法附加文件；如果已构建诊断包，将诊断包路径提供给搭档以便在浏览器中上传附件。
6. **导出诊断包（Export）** —— 仅在搭档明确要求导出诊断包时执行；绝不主动构建。如果问题受理时的目标是提交缺陷报告，只需说明一次“如有需要可提供脱敏后的诊断包”，然后等待。询问所需的脱敏级别，并说明各自包含的内容：`skeleton`（不包含工具结果正文）、`evidence`（仅保留被引用事件的工具结果正文）、`full`（保留全部）。按照 `templates/bundle-README.md` 构建诊断包，先派发 `prompts/scrub.md`，再派发 `prompts/scrub-audit.md`，循环执行两者直到审计返回 `CLEAN`。完成诊断包模板中的证据核查与一致性校验（reconciliation），然后再展示最终的脱敏日志、文件清单，以及隐私与证据核查结果。仅在获得批准后进行归档（`zip -r` 或 `tar -czf`）。给出归档路径的同时，说明其包含的内容，指引搭档查看脱敏日志以了解替换项，并明确提示脱敏可能会有遗漏：搭档在分享前必须逐一审查每个文件。
7. **相似会话排查（Similar sessions）** —— 当被要求时执行。将已确认的发现转化为特征签名（signature），按修改时间（mtime）和大小列出候选会话，找到标记行号，为每个候选会话并行派发 `prompts/similar-session.md`，并将结果追加到报告第 9 节。

## 快速参考

七位维度分析师始终全部运行。下表说明在步骤 3 中你应当优先自行阅读哪块区域，以及在分诊结论中应当优先引出哪些发现。

| 抱怨描述 | 优先阅读与结论领衔维度 |
|---|---|
| “耗时太长” | `cost-and-time`、`stumbles` |
| “为什么做了这么多额外工作？” | `repeated-work`、`plan-adherence` |
| “为什么这么贵？” | `cost-and-time` |
| “它到底在干什么？”（仍在运行中） | `skill-timeline`；并在覆盖范围说明中注明正在进行中 |
| “它忽略了计划” | `plan-adherence`，优先查看上下文压缩（compaction）行 |
| “技能 X 从未触发” | `skill-timeline` |

## 铁律

- **上下文安全。** 单行会话记录就可能达到一兆字节。每次读取任何会话文件时，都必须严格遵循 `references/context-safety.md`。
- **只读原则。** 绝不修改、移动或删除任何会话文件。
- **向子智能体传递精确路径。** 子智能体的“当前会话”是它自己的会话。必须传递绝对路径和 ID。
- **仅限人类提示词。** Hook 输出、系统提醒（system reminders）和工具结果都不是你搭档的话。在子智能体会话记录中，“user”是父智能体。
- **不做 superpowers 诊断。** 报告第 7 节只陈述参与程度并就此止步。绝不点名某个技能存在缺陷，也不提出修改建议。即便搭档催促给出修复方案也不得破例；请引导至 issue 步骤，并说明如有需要可提供诊断包。也不要向你的搭档提供改进建议。
- **审批门控。** 在搭档审阅脱敏日志和文件清单之前，禁止打包归档。在搭档批准确切文本之前，禁止提交 issue 或发表评论，且严禁提交包含占位符摘要的内容。
- **先受理，后分析。** 在搭档回答受理问题之前，步骤 2–7 的任何内容都不得开始。如果搭档不在场，写出问题并停止等待。你代为拼凑的陈述不算回答。若请求本身已经明确界定了范围——例如某个具体事件、当前正在运行什么，或要运行哪项分析——则该请求本身即可作为问题陈述：先作答，再追问。整场会话泛泛而问的“为什么”只是抱怨。

## 危险信号（Red Flags）

| 脑海中的念头 | 现实情况 |
|---|---|
| “问题很明显，跳过受理步骤吧” | 问题陈述决定了所有分析的范围。必须询问。 |
| “搭档不在，我帮他把问题陈述补全” | 你无法凭空重构搭档真正想要什么。写下问题并停止。 |
| “我先全面扫一遍，最后再问” | 缺乏范围界定的全量扫描会把预算浪费在错误的问题上。先问清楚。 |
| “他们想要缺陷报告，我现在就先把诊断包建好” | 诊断包里打包的是搭档的会话数据。仅在他们明确要求时才构建。 |
| “只是很小的定向修改，不需要重构” | 无论多小，这都不是你来决定的。汇报证据；由分诊人员决定。 |
| “每个 token 的价格大家都知道” | 凡不是你从会话记录里计算出来的数字都是编造的。要么给出引用，要么删掉。 |

## ZeroFlow 工作流集成（RSI 与复盘）

当在 ZeroFlow 中作为 `retrospect` 节点执行时：
1. 运行 `zf journal summary` 和 `zf rsi analyze --include-spans`，收集覆盖全部 7 个维度的真实 `span:` / `event:` / `thread:` / `node:` 证据。
2. 将完整复盘报告暂存至 `"$ZF_STAGE_DIR/retrospect-report.md"`，并通过 `zf artifact register --name retrospect-report --from "$ZF_STAGE_DIR/retrospect-report.md"` 注册产物。
3. 对于有充分证据支撑的具体改进，通过 `zf rsi propose --from-file "$ZF_STAGE_DIR/proposal.json"` 提交提案，并运行 `zf rsi verify --id <proposal_id>`（Critic/Pruner 门控）。
4. **严禁自我批准或自我应用 RSI 提案：** 在 ZeroFlow RBAC 下，`approve` / `apply` / `rollback` 仅限人类执行。在报告中汇总已验证的提案，并通过 `zf node finish --output next --summary "..."` 结束节点。

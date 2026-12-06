---
name: sp-code-review
description: 当进入代码自查、同行代码审查或回归审查阶段，需要对代码改动进行 Spec 合规性与代码质量两阶段严格审查并决定放行或退回返工时必须使用本技能。
---

# 两阶段代码审查协议（Code Review）

## 核心铁律（Iron Laws）

1. **严格执行两阶段审查（先审 Spec 合规，再审代码质量）**：未满足需求/设计规格的代码，写得再漂亮也必须退回。
2. **禁止敷衍式“看起来不错”**：必须亲自核查真实 Diff、运行新鲜验证命令，并逐条对照需求/根因报告与边界风险。
3. **严禁对 Critical / Important 缺陷放行**：发现阻断或重要缺陷时，必须登记详尽的审查报告并通过 `zf node report --output error` 退回编码节点修复！

---

## 两阶段审查流程

### 准备：拉取真实上下文与 Diff
1. 调用 `zf flow status`、`zf node info` 与 `zf artifact list --latest-only`；
2. 通过 `zf artifact recall` 读取上游需求/方案/任务边界（或根因报告）以及待审查的代码 PatchSet（也可结合 `git diff` / 源文件完整阅读改动上下文）；
3. **善用独立子代理做无偏审查**：你可以派发一个全新上下文的原生审查子代理，仅提供“上游规格要求 + 真实代码 Diff”进行盲审，再由你复核并交叉验证其发现，避免陷入先入为主的盲区！

### 第一阶段：规格合规性审查（Spec Compliance）
逐条核对以下问题：
- 是否完整实现了子任务/缺陷报告要求的所有功能点或修复点？
- 是否存在遗漏的边界条件、错误处理或接口契约偏差？
- 是否出现了超出作用域的无关修改（Scope Creep / 破坏性副改动）？
- 是否满足 TDD 要求（新增了能覆盖新行为或复现原缺陷的自动化测试）？

### 第二阶段：代码质量与工程安全审查（Code Quality & Safety）
逐条核对以下问题：
- **正确性与并发/状态安全**：空值、越界、竞态、资源泄漏、错误吞咽、事务一致性；
- **安全红线**：硬编码密钥/凭证、路径穿越、注入风险、权限绕过；
- **可维护性**：职责清晰、命名准确、无冗余死代码、符合仓库既有风格；
- **验证证据**：结合 `sp-verification-before-completion` 亲自运行最新单测与静态检查命令，读取完整输出与退出码。

---

## 问题严重度分级与出口决策

| 严重度 | 定义 | 出口决策 |
| --- | --- | --- |
| **Critical（阻断）** | 未满足核心需求、测试失败、安全漏洞、数据损坏/崩溃风险、编译或检查失败 | **必须选择 `error` 出口退回修复** |
| **Important（重要）** | 关键边界漏测、明显性能/并发隐患、严重违反架构契约或接口约定 | **必须选择 `error` 出口退回修复** |
| **Minor（建议）** | 可读性微调、注释/命名润色等非功能性建议 | 记录到报告中，可选择 `next` 放行 |

---

## 登记报告与上报出口

1. 核对模板（如 `builtins/templates/verify.md`）的 `required_frontmatter`（含 `passed: true/false`）与 `required_sections`；
2. 审查报告中必须列出：**审查范围、第一阶段合规结论、第二阶段质量发现（按 Critical / Important / Minor 分级并精确到 `文件:行号`）、实测命令与原始结果摘要**；
3. 写入 `$ZF_STAGE_DIR/verify-report.md`，调用 `zf artifact register --name verify-report --from "$ZF_STAGE_DIR/verify-report.md"`；
4. 调用 `zf artifact verify --target-node "$ZF_NODE_ID" --completeness-only` 确认齐全；
5. 调用 `zf node report` 上报：
   - 全部通过（无 Critical / Important）：`zf node report --output next --summary "两阶段审查与测试全部通过，无阻断缺陷。"`
   - 存在 Critical / Important：`zf node report --output error --summary "发现 N 个阻断/重要问题需返工：<简明列表>"`

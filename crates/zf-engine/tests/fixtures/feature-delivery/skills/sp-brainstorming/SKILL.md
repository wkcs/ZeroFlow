---
name: sp-brainstorming
description: Use when clarifying ambiguous requirements or scoping a new feature before architecture or implementation begins.
---

# 需求澄清与头脑风暴协议（Brainstorming）

## 铁律
**禁止在需求边界尚未澄清前盲目猜测并拍板核心假设，也禁止产出不可客观测试的空洞 PRD。**

## 执行要点
1. **先摸清代码库现状**：调用 `zf context` 读取原始请求、节点声明模板与合法出口；先调研现有代码库，凡能从代码/配置查明的事实绝不打扰用户。
2. **结构化澄清歧义**：遇真正影响产品行为、接口或数据边界的未决问题，调用 `zf_ask` 提 1~4 个高杠杆决策点（优先单选/多选并将推荐项置首）。需求已清晰无歧义则直接推进并记录已核实假设。
3. **对比方案并坚持 YAGNI**：对比至少 2 种可行方向与维护成本，明确划分 **In-Scope** 与 **Out-of-Scope**。
4. **客观可测的验收标准**：严格遵循 `zf context` 声明的模板结构；每条验收标准须给清输入、预期行为与边界错误码（禁用“性能良好”“体验流畅”等空话）。通过 `zf artifact register` 登记后调用 `zf node finish` 上报。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “需求很简单，不用看代码直接写” | 脱离现有代码现状的 PRD 会导致下游设计返工。 |
| “我自己替用户选就行，省得调 `zf_ask`” | 影响产品行为或数据边界的歧义必须由人类通过审批中心拍板。 |
| “验收标准写‘功能正常’就够了” | 不可测的标准会让下游开发与验收无法客观判定完成度。 |

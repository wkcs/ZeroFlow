---
name: sp-verification-before-completion
description: Use immediately before claiming any implementation, fix, review, or integration verification is complete or passing.
---

# 完成前铁证验证协议（Verification Before Completion）

## 铁律
**NO COMPLETION CLAIMS WITHOUT FRESH VERIFICATION EVIDENCE（没有在最后一次改动后亲手运行的新鲜验证证据，严禁宣称“通过”或“完成”）。**

## 五步验证门禁
1. **IDENTIFY**：明确直接证明断言的完整命令（单测、集成测试、类型检查、Lint/Clippy、构建）。
2. **RUN**：在**最后一次编辑完成后**完整运行（不跳测、不复用过期输出）。
3. **READ**：读取真实退出码（`exit 0`）、通过/失败/忽略用例数及全部 Warning/Error。
4. **VERIFY**：确认输出真正覆盖所有核心验收标准，而非只跑空测试或无关子集。
5. **CLAIM**：在报告与 `zf_node_report` 中引用实际命令、退出码与关键计数；有失败项如实报告。

## 集成/回归失败归因
担任集成或回归验收节点且验证失败时：记录失败用例名、精确报错与复现命令，并将失败**明确归因到具体上游子任务/节点 ID**（便于精准局部返工），登记全部必填交付件（含二进制日志包若声明）后调用 `zf_node_report(output="error")`。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “应该通过了 / 看起来没问题” | 禁用猜测词，立即跑真实命令拿退出码。 |
| “改最后一行注释前刚跑过” | 任何编辑后都可能引入新错误，必须重跑。 |
| “子代理跟我说测过了” | 必须亲自核查真实命令输出或复跑核心验证命令。 |

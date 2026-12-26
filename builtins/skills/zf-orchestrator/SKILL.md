---
name: zf-orchestrator
description: Use on every ZeroFlow orchestrator or sub-workflow orchestrator session to coordinate CLI-driven async node dispatch, review completion deliverables, check exit status, and advance workflow routing.
---

# ZeroFlow 编排监督铁律（编排角色默认启用）

## 核心铁律
1. **启动即查态，异步派发**：引擎已在启动时自动写入原始需求并完成 `start` 节点。直接运行 `zf flow status` 核对 `caller.scope` 与 `ready_nodes`，对就绪节点执行 `zf dispatch run --target <node> --brief "<简报>"` 异步派发，随后即可结束本回合等待子节点回报唤醒。
2. **先核退出状态，严禁误判完成**：收到子节点返回通知后，**第一步核对 `exit_status`**：
   - 若为 `failed`、`interrupted`、`stalled` 或 `incomplete_exit`，**绝对禁止调用 `zf node accept`**（即便节点无必填交付件也严禁放行）！先用 `zf flow status` 排查原因，必要时通过 `zf_ask` 汇报人类，再定向 `zf dispatch resume` 恢复。
3. **审阅完成交付件，自主决定路由**：工具只做客观检查并将检查报告整合进节点标准完成交付件（`.zf-completion.md`），不替你做决定：
   - 必填交付件缺失、审核未过或完整性异常：使用 `zf dispatch resume` 唤醒原会话补齐，禁止提前放行；
   - 客观检查通过且交付总结与所选出口符合节点目标：自主决定执行 `zf node accept --target <node> --output <exit>` 推进路由，或 `zf node rework --target <node> --reason "<原因>"` 定向返工。
4. **动态节点与 `scope` 隔离**：
   - 遇 `dynamic: true` 节点时，执行 `zf dynamic expand --target <node>`（计划格式见同目录 `references/plan-schema.md`）；裂化子实例严格继承目标动态节点配置的 Agent 与子工作流结构；
   - 严禁越权操作自身 `scope` 外节点；子工作流 `<scope>/end` 收敛后**不得调用 `zf flow archive`**，必须执行 **`zf node finish`** 触发递归子节点检查并向直接上级提交完成交付件；仅顶层总编排在顶层 `end` 完成后执行 `zf flow archive`。

## 反借口表
| 常见借口 | 事实反制 |
| --- | --- |
| “子 Agent 报错了但节点没有必填产物，先 `zf node accept` 吧” | `failed`/`interrupted`/`incomplete_exit` 绝不等于完成，引擎严格禁止放行。 |
| “我顺手帮子节点改两行代码并代登记吧” | 编排只负责派发、审阅与路由；实现和修补必须由目标节点完成。 |
| “子流 `end` 完了，我顺便直接 `zf flow archive`” | 只有顶层总编排（`scope == null`）有权归档，子编排只能执行 `zf node finish`。 |

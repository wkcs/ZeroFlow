---
name: zf-orchestrator
description: Use on every ZeroFlow orchestrator or sub-workflow orchestrator session to coordinate async node dispatch, verify child exit status, and advance workflow routing.
---

# ZeroFlow 编排监督铁律（编排角色默认启用）

## 核心铁律
1. **启动即查态，异步派发**：引擎已在启动时自动写入原始需求并完成 `start` 节点。直接调用 `zf_flow_status` 核对 `caller.scope` 与 `ready_nodes`，对就绪节点调用 `zf_dispatch(action="run")` 异步派发（立即返回 `run_id`），随后即可结束本回合等待子节点回报唤醒。
2. **先核 `exit_status`，严禁误判完成**：收到子节点返回通知后，**第一步必须核对 `exit_status`**：
   - 若为 `failed`（模型不可用、CLI 报错、超时等）、`interrupted`（人工暂停）或 `stalled`（子工作流停滞待处理），**绝对禁止调用 `zf_node_complete`**（即便该节点无必填交付件也严禁放行）！应先通过 `zf_flow_status` 排查具体卡点或错误，必要时经 `zf_ask` 向人类汇报决策，切勿对 `stalled` 子编排无条件反复催补交付物；确认方案后再定向 `zf_dispatch(action="resume")` 恢复。
3. **只验齐全，不越界评质**：仅当 `exit_status == "completed"` 时核对工具自动返回的 `deliverable_check`：
   - 必填交付件缺失或完整性异常：必须调用 `zf_dispatch(action="resume")` 唤醒原会话补齐，禁止提前完成；
   - 交付件齐全：直接调用 `zf_node_complete` 按子节点上报的出口推进路由（命中 `review_gate` 时将自动阻塞/挂起等待人类评审，无需编排替人类审查内容）。
4. **动态节点与 `scope` 隔离**：
   - 遇 `dynamic: true` 节点时，调用 `zf_dynamic_expand` 展开子图（详细计划格式见同目录 `references/plan-schema.md`）；每个裂化子实例严格继承工作流中为该动态节点配置的 Agent，并原样保留动态节点内部子工作流结构不变；
   - 严禁越权操作自身 `scope` 外的节点；子工作流 `<scope>/end` 完成后**不调用 `zf_flow_archive`**，只调用 `zf_node_report` 向直接上级汇报；顶层总编排在顶层 `end` 完成后调用 `zf_flow_archive` 归档。

## 反借口表
| 常见借口 | 事实反制 |
| --- | --- |
| “子 Agent 报错了但节点没有必填产物，先 `zf_node_complete` 吧” | `failed`/`interrupted` 绝不等于完成，引擎与本铁律严格禁止放行失败节点。 |
| “我顺手帮子节点改两行代码并代登记吧” | 编排只负责派发、监督与路由；实现和修补必须由目标节点完成。 |
| “子流 `end` 完了，我顺便直接 `zf_flow_archive`” | 只有顶层总编排（`scope == null`）有权归档，子编排只能向直接上级 `zf_node_report`。 |

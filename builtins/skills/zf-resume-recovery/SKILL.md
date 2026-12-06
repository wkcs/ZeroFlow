---
name: zf-resume-recovery
description: 当在新会话中接管一个进行中、挂起或意外中断的工作流，或需要将已中断/缺失交付件的节点唤醒续跑时必须使用本技能。
---

# ZeroFlow 断点恢复与会话接管协议

## 核心铁律（Iron Laws）

1. **绝不重跑已处于 `completed` 状态的节点**（除非人类或下游通过 `error` 出口 / `zf flow rework` 明确发起定向返工）。
2. **优先恢复原会话句柄**：对 `interrupted`、`waiting_for_approval` 已解冻、或交付件不齐全被打回的节点，必须优先调用 `zf dispatch resume` 恢复原 `resume_session_id`，保留推理与修改上下文。
3. **只读核查基线**：恢复前严禁手动修改 `.zeroflow/` 文件，以 `zf flow status` 与 `RESUME.md` 为单一真相源。

---

## 标准恢复流程

1. **只读读取快照文档**：
   - 读取 `.zeroflow/flows/<flow-id>/RESUME.md` 与 `README.md`，了解原始任务要求、已完成节点、可复用会话句柄与最近编排备注。
2. **查询实时状态与事件游标**：
   - 执行 `zf flow status --include-events --events-limit 30`（或 `zf_flow_status`）；
   - 执行 `zf approval list --pending-only`（或 `zf_approval_list`）确认是否存在尚未解决的人类审批或 Gerrit 评审单；
   - 执行 `zf artifact list --latest-only` 确认哪些交付件已登记。
3. **按优先级分类处置**：
   - **存在待人类审批（`Pending`）**：不要重复发起提问或强行绕过，向人类清晰汇报审批单 ID 与阻塞节点，等待裁决。
   - **存在 `interrupted` 节点**：调用 `zf dispatch resume --target <node_key> --message "会话已恢复，请基于既有上下文继续完成节点工作并通过 zf node report 上报"`。
   - **存在 `running` 但已有 `node_reports` 的节点**：检查其 `deliverable_check` 齐全性；缺失则 `zf dispatch resume` 打回补齐，齐全则 `zf dispatch complete` 按上报出口提交路由。
   - **存在 `reworking` 或 `ready` 节点**：按正常编排流程通过 `zf dispatch run` 派发推进。
   - **仅剩 `end` 节点就绪**：核查上一节点交付件齐全后，闭环 `end` 并执行 `zf flow archive`（子工作流编排 Agent 则调用 `zf node report` 向直接上级回报）。

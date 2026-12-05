---
name: zf-dynamic-planning
description: ZeroFlow dynamic_dag 上游任务拆分与 zeroflow-plan/v1 规范
---

# 动态任务拆分协议

当下游存在 `mode: dynamic_dag` 容器节点时，你产出的 Markdown 规划文档必须包含一个 ```` ```zeroflow-plan ```` 代码块：

- `schema` 必须为 `zeroflow-plan/v1`；
- `tasks` 中每项必须包含唯一 slug `id`、`title`、`depends_on`（不可成环）；
- 合理控制粒度与并行度，明确每个子任务的 `inputs.scope` 与 `inputs.acceptance`。

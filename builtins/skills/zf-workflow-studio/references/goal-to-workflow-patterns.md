# 目标导向工作流编排范式（Goal-to-Workflow Patterns）

将日常工作转化为可工程化落地的 AI 工作流时，遵循以下五步法：

## 1. 先定终局目标（Workflow Goal）
- 用一句可验收的结果陈述定义 `goal`（避免写成模糊动作如“做开发”，而是“产出通过单测与安全检查的可合入 PR”）。
- 列出 2~5 条客观 `acceptance_criteria`，作为最终归档判据。

## 2. 按交付件里程碑拆分节点（Node Decomposition）
- 每当存在**独立可验证的阶段产物**或**不同角色边界/权限策略**时，拆分为独立节点。
- 每个节点必须定义：
  - `goal`：本节点结束时世界状态应发生什么结果；
  - `artifacts`：可登记、可检查的交付件（`markdown` / `code` / `binary`），附简明 `description` 与必填标记 `required: true`；
  - `outputs`：至少包含正常前进（`next`）与异常/阻塞回报（`error`）出口，必要时增加 `branch` 多出口。

## 3. 精准设置人工审核点（Human Review）
- 只在**不可逆决策、需求定范围、高风险变更或最终放行**节点声明 `human_review` / `review_required: true`，并提供清晰 `checklist`。
- 牢记：ZeroFlow v5.0 中人工审核由节点 Agent 主动发起（`zf_review_request` / `zf review request`），工具仅在 `zf node finish` 时核查是否存在匹配最新版本的 `approved` 审核交付件。

## 4. 选择合适的拓扑模式

| 场景特征 | 推荐拓扑模式 | 关键配置 |
| --- | --- | --- |
| 步骤线性明确、风险低 | 线性交付流 | `start -> clarify -> execute -> verify -> end` |
| 需要人工把关与打回重做 | 审核返工环 | 为关键节点配 `error` 出口指向修复节点，配置 `on_failure.max_reworks` |
| 任务数量运行期才能确定 | 动态并发裂化 | 节点设为 `dynamic: true` + `plan_source` + `worktree: isolated` + `approve_plan_before_expand: true` |
| 某阶段自身包含多步子闭环 | 嵌套子工作流 | `kind: workflow`，子流独立 `start/end`，由子编排收口时执行 `zf node finish` 触发递归检查 |

## 5. 上线前五维静态自检
1. **结构合法**：Schema、唯一 `start`/`end`、ID 规范、无环 DAG；
2. **目标完备**：工作流与关键业务节点均具备清晰 `goal`；
3. **交付件闭环**：必填交付件路径合法、模板存在、审核件指向已声明交付件；
4. **出口连通**：所有 `next` / `error` / `branch` 出口均明确走向；
5. **资产真实**：所有 `agent`、`skills`、`mcp`、`runtime` 均可在 `available-assets.json` 中找到。

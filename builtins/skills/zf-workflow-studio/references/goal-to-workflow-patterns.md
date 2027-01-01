# 目标导向工作流编排范式（Goal-to-Workflow Patterns）

将日常工作转化为可工程化落地的 AI 工作流时，遵循以下六步法：

## 1. 先理清终局结果与适用场景
- 与用户对齐工作流要解决的问题，用简明的 `description` 说明适用场景；具体阶段目标与验收标准交由各节点绑定的 Agent 在执行期自主把控，避免让用户在工作流配置中填写冗长标准。

## 2. 按交付件里程碑拆分节点（Node Decomposition）
- 每当存在独立可验证的阶段产物或不同角色权限边界时拆分为独立节点。
- 每个节点定义：清晰的 `name`、`agent`、`artifacts`（`markdown` / `code` / `binary`）、`outputs`（仅 `next` 常规流转或 `error` 异常回退，多分支通过多个不同 `id` 的 `next` 出口实现），必要时补充简短 `prompt_brief`。

## 3. 精准设置人工把关点（Human Review）
- 只在不可逆决策、定范围、高风险变更或最终交付处声明 `human_review` / `review_required: true`，并附清晰 `checklist`。
- 人工审核由节点 Agent 主动调用 `zf_review_request` 发起，工具在 `zf node finish` 时核验匹配最新版本的 `approved` 审核交付件。

## 4. 选择合适的拓扑模式

| 场景特征 | 推荐拓扑模式 | 关键配置 |
| --- | --- | --- |
| 步骤线性明确、风险低 | 线性交付流 | `start -> clarify -> execute -> verify -> end` |
| 入口需自动分诊走不同路径 | 多分支独占路由 + 统一收敛 | 入口节点配多个不同 `id` 的 `kind: next` 出口指向不同子链，最终汇入同一验收节点（引擎自动将未选中分支级联置 `skipped`） |
| 需要人工把关与打回重做 | 有界审核返工环 | 配 `error` 出口与 `on_failure: { max_reworks: 3, escalation_after: 2 }` |
| 任务数量运行期才能确定 | 动态并发裂化 | `dynamic: true` + `plan_source` + `worktree: isolated` + `approve_plan_before_expand: true` |
| 某阶段自身包含多步子闭环 | 嵌套子工作流 | `kind: workflow`，子流独立 `start/end`，收口时执行 `zf node finish` 触发递归检查 |
| 需要持续自我改进 | 尾置复盘与 RSI 节点 | 终审后接入只读复盘节点（`zf journal summary` + `zf rsi analyze/propose/verify`） |

## 5. 上线前静态自检（`zf wf lint`）
1. **结构合法**：Schema、唯一 `start`/`end`、ID 规范、无环 DAG；
2. **交付件闭环**：路径合法、模板存在、审核件指向已声明交付件；
3. **出口连通**：所有节点可达且可收敛至 `end`；
4. **资产真实**：所有 `agent`/`skills`/`mcp`/`runtime` 均真实存在；
5. **Harness & Loop**：返工边有 `max_reworks` 上限、动态并发节点开启 `worktree: isolated`、`SKILL.md` ≤32KB 且遵循 CSO 规范。

## 6. 零门槛交互原则
- 面向小白用户描述节点与确认项时，始终使用生活化、业务化的中文标签（如“先弄清楚你要做什么”而非“执行需求澄清 Prompt”）。

# Loop 保护、有界返工升级与跨会话恢复细则（`zf-orchestrator`）

## 1. 跨会话接管标准动作
收到 `SessionStart/compact`、`clear`、`resume` 或人工恢复指令后，按序执行：
1. `zf resume`：获取 `completed_nodes_do_not_rerun`、`recent_rulings`、`deferred_minors`、`latest_checkpoint` 与单一确定性 `next_recommended_action`；
2. `zf flow status`：核对 `caller.scope` 与每个节点的实时状态；
3. 对已完成节点**绝不重新派发**；对处于 `interrupted` 或 `failed` 的节点先读失败摘要与账本，决定 `zf dispatch resume --target <node> --message "<自定义唤醒提示词>"`（不传 `--message` 时使用默认续跑提示）、`zf node rework` 还是向人类升级。

## 2. 分轮次返工升级（有界修复循环）
- **常规返工（第 1 ~ `escalation_after - 1` 轮）**：可沿原会话上下文补齐缺失项或按具体 `file:line` 修复问题；每次打回必须给出**可检验的失败证据**（测试输出、行级批注、规格偏差项）。
- **升级切换（第 `escalation_after` 轮起）**：引擎自动清除 `resume_session_id` 并按需切换 `escalation_model`（自动写入 `Escalation` 账本）。编排器必须在 `--brief` 中要求新会话：“**先独立阅读当前代码与规格，从零验证根因，不要沿用上一轮假设**。”
- **硬熔断（达到 `max_reworks`）**：立即停止返工循环；若属非破坏性设计权衡且有明确 Spec 依据，可记账裁决 `Ruling:` 并标注待终审关注；若属核心缺陷或路径不明，立即 `zf_ask` 请求人类拍板。

## 3. 多分支收敛与快车道动态升级
- 分支路由（如 `intake` 的 `feature` / `bugfix` / `quick`）确定后，引擎自动将未选中分支级联标记为 `skipped`；汇聚节点会在活跃分支全部完成后自动解锁。
- 若人工通过 `GraphPatchOp::SkipNode` 跳过某节点，引擎会将其识别为“透传跳过”并放行下游。
- 快车道节点若发现范围膨胀并走 `error` 出口升级（如 `quick-execute:error -> brainstorm`），引擎会自动重激活目标节点并将后继 `skipped` 节点复位为 `pending`，编排器只需按 `zf flow status` 正常派发新就绪节点即可。

## 4. `dynamic: true` 动态裂化与 PlanGate
- 上游计划产物（内嵌 `zeroflow-plan/v1` YAML 块）就绪后，调用 `zf dynamic expand --target <node>`；
- 若容器开启 `approve_plan_before_expand: true`，命令会返回挂起状态（退出码 `5`），立即正常结束回合等待人类在工作台审批并点燃子图；
- 动态子工作流开启 `worktree: isolated` 时，各子任务在独立 Git Worktree 中并行执行，避免互相覆盖。

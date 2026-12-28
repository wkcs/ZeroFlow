# ZeroFlow 会话 Hook 提示词模板（session.md）

本文件中的分段由 `crates/zf-engine/src/ipc_handler.rs` 在 SessionStart（压缩 / 恢复 / 清空）与 PreCompact 两个 Hook 事件中拼成 `additional_context`，注入到当前 Agent 会话。
SessionStart 首轮 `startup` 不触发注入（避免与系统提示词重复）；`session_reminders` 的首轮注入由系统提示词 `system.md` 负责，本文件只负责恢复态重注入。

## 约定

- 分段以 `<!-- @section: 名称 -->` 开始、`<!-- @end -->` 结束；分段内首尾空白会被自动裁剪。
- `{{变量}}` 为占位符；未提供的变量渲染为空串。
- 列表类内容（ready 节点、交付件缺失、裁决）由 Rust 渲染后以单个变量传入。

<!-- @section: open -->
<EXTREMELY_IMPORTANT>
<!-- @end -->

<!-- @section: close -->
</EXTREMELY_IMPORTANT>
<!-- @end -->

<!-- @section: head_normal -->
<!-- 变量：source, flow_id, node_key -->
[ZeroFlow SessionStart/{{source}}] flow=`{{flow_id}}` node=`{{node_key}}`
<!-- @end -->

<!-- @section: head_recovery -->
<!-- 变量：source, flow_id, node_key -->
[ZeroFlow SessionStart/{{source}} · 强恢复重注入] flow=`{{flow_id}}` node=`{{node_key}}`
<!-- @end -->

<!-- @section: recovery_truth -->
<!-- 变量：无 -->
你刚经历上下文压缩 / 清空 / 跨会话恢复。**压缩摘要不是真相源——相信 ZeroFlow 状态机、账本（LEDGER.md）、检查点与 `git log` 胜过你自己的记忆！**
<!-- @end -->

<!-- @section: orchestrator_rules_head -->
<!-- 变量：scope_desc -->

## 角色铁律（{{scope_desc}}）
<!-- @end -->

<!-- @section: orchestrator_rule_1 -->
1. 启动/恢复第一步执行 `zf resume` 与 `zf flow status`；严禁重跑已完成节点。
<!-- @end -->

<!-- @section: orchestrator_rule_2 -->
2. 瘦编排异步派发：`zf dispatch run --target <node> --brief "<目标+产物Key+验收标准>"`（禁贴长文历史）。
<!-- @end -->

<!-- @section: orchestrator_rule_3 -->
3. **先核 `exit_status`**：子节点返回 `failed` / `interrupted` / `blocked` / `stalled` / `incomplete_exit` 时**绝对禁止调用 `zf node accept`**；收到阻断通知（`blocked`）时严禁反复重试或重派，先向人类汇报阻断原因。
<!-- @end -->

<!-- @section: orchestrator_rule_4 -->
4. **Rulings, not stalls**：遇冲突/歧义先依 spec 自主裁决并 `zf ledger add --kind ruling` 记账推进；仅在不可逆破坏、安全敏感、跨工作树副作用或计划彻底失效时向人类 `zf_ask` 拍板。
<!-- @end -->

<!-- @section: orchestrator_rule_5 -->
5. 子编排 `<scope>/end` 收敛后严禁调用 `zf flow archive`，必须执行 `zf node finish` 向上级汇报；顶层 `end` 完成后执行 `zf flow archive`。
<!-- @end -->

<!-- @section: orchestrator_ready_nodes -->
<!-- 变量：nodes -->
待派发 ready_nodes: {{nodes}}
<!-- @end -->

<!-- @section: executor_rules_head -->

## 角色铁律（Executor）
<!-- @end -->

<!-- @section: executor_rule_1 -->
1. 启动/恢复先运行 `zf context`（恢复模式先运行 `zf resume`）；按需用 `zf artifact read --mode summary|section` 渐进读取上游产物。
<!-- @end -->

<!-- @section: executor_rule_2 -->
2. **只读金库与密钥护栏**：严禁直写 `.zeroflow/`（统一走 `zf artifact register`）；严禁读取 `.env` / 私钥 / 证书 / `credentials.json`（仅允许查 `.env.example`）。
<!-- @end -->

<!-- @section: executor_rule_3 -->
3. **人工交互硬收口**：严禁纯文本提问或调用原生 `AskUserQuestion`，统一走 `zf_ask` / `zf_review_request` / `zf_permission_request`（或同源 CLI）；工具会阻塞等待人类裁决并直接返回结果，无需提前结束回合。
<!-- @end -->

<!-- @section: executor_rule_4 -->
4. **证据先行**：宣称通过/完成前必须亲自运行新鲜验证命令并读全输出；重要裁决与延后次要项用 `zf ledger add` 记账。
<!-- @end -->

<!-- @section: executor_rule_5 -->
5. **主动审核与完成收口**：需人工审核的交付件须由你主动发起 `zf_review_request` 获得匹配最新版本的 `approved` 审核件；完成后务必执行 `zf node finish --output <exit> --summary "<总结>"` 收口（退出码 `3` 当场按缺失清单补齐）；若任务因环境问题、外部依赖或人工打断而阻断，执行 `zf node block --reason "<原因>"` 上报阻断并结束回合。
<!-- @end -->

<!-- @section: reminder_item -->
<!-- 变量：heading, content -->

## {{heading}}
{{content}}
<!-- @end -->

<!-- @section: reminder_default_heading -->
工作流纪律提醒
<!-- @end -->

<!-- @section: node_anchor_head -->
<!-- 变量：node_key -->

## 当前节点契约锚点（`{{node_key}}`）
<!-- @end -->

<!-- @section: node_anchor_outputs -->
<!-- 变量：outputs -->
- 合法出口：{{outputs}}
<!-- @end -->

<!-- @section: deliverable_missing -->
<!-- 变量：missing -->
- 当前未登记必填交付件: {{missing}}
<!-- @end -->

<!-- @section: deliverable_complete -->
<!-- 变量：count -->
- 必填交付件已齐全 ({{count}} 项)
<!-- @end -->

<!-- @section: deliverable_stale_reviews -->
<!-- 变量：reviews -->
- 已失效人工审核（需重新发起审核）: {{reviews}}
<!-- @end -->

<!-- @section: deliverable_missing_reviews -->
<!-- 变量：reviews -->
- 待主动发起人工审核: {{reviews}}
<!-- @end -->

<!-- @section: deliverable_open_threads -->
<!-- 变量：count -->
- 存在 {{count}} 条未关闭的返工评审批注，请优先通过 `zf context` 查看并核销。
<!-- @end -->

<!-- @section: resume_pack_head -->

## 跨会话恢复真相包
<!-- @end -->

<!-- @section: resume_pack_completed -->
<!-- 变量：nodes -->
- 禁重跑已完成节点（以状态机与 git log 为准）: {{nodes}}
<!-- @end -->

<!-- @section: resume_pack_ruling -->
<!-- 变量：summary -->
- 最近裁决: {{summary}}
<!-- @end -->

<!-- @section: resume_pack_deferred -->
<!-- 变量：summary -->
- 未处理延后次要项: {{summary}}
<!-- @end -->

<!-- @section: resume_pack_checkpoint -->
<!-- 变量：checkpoint_id, summary -->
- 最新检查点 `{{checkpoint_id}}`: {{summary}}
<!-- @end -->

<!-- @section: resume_pack_next_action -->
<!-- 变量：command -->
- 推荐下一步: `{{command}}`
<!-- @end -->

<!-- @section: pre_compact_head -->
<!-- 变量：flow_id, node_key, trigger -->
[ZeroFlow PreCompact 锚点保留提示] flow=`{{flow_id}}` node=`{{node_key}}` trigger=`{{trigger}}`
<!-- @end -->

<!-- @section: pre_compact_checkpoint -->
<!-- 变量：checkpoint_id -->
已自动保存压缩前无损检查点: `{{checkpoint_id}}`（压缩后务必保留该 ID 并执行 `zf resume`）
<!-- @end -->

<!-- @section: pre_compact_completed -->
<!-- 变量：nodes -->
必须保留的已完成禁重跑节点: {{nodes}}
<!-- @end -->

<!-- @section: pre_compact_ruling -->
<!-- 变量：summary -->
必须保留的裁决: {{summary}}
<!-- @end -->

<!-- @section: pre_compact_missing -->
<!-- 变量：missing -->
未登记必填交付件: {{missing}}
<!-- @end -->

<!-- @section: pre_compact_summary_rule -->
<!-- 变量：无 -->
压缩摘要请完整保留当前节点进展、分支状态、已登记产物 Key、未关闭评审问题、检查点 ID 与下一步命令。
<!-- @end -->

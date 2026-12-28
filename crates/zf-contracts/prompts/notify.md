# ZeroFlow Agent 间消息通知模板（notify.md）

本文件中的分段由 `crates/zf-orchestrator/src/orchestrator.rs` 与 `crates/zf-orchestrator/src/ipc_handler.rs` 在节点完成、阻断、异常退出、收口提醒、审批裁决等事件发生时拼成消息，注入到目标 Agent 会话。
这些消息直接决定上级编排如何判定子节点状态（完成 / 阻断 / 失败），修改时务必保留 `严禁误判完成` 等硬约束语义。

## 约定

- 分段以 `<!-- @section: 名称 -->` 开始、`<!-- @end -->` 结束；分段内首尾空白会被自动裁剪。
- `{{变量}}` 为占位符；未提供的变量渲染为空串。
- 列表类内容（交付件明细、审核核验、子节点核验）由 Rust 渲染后以单个变量传入。

<!-- @section: node_report -->
<!-- 变量：node_key, output, summary, escalation_note, completion_line, acceptance_section, guidance -->
节点 `{{node_key}}` 已通过 `zf node finish` 提交完成交付件（出口：`{{output}}`）：{{summary}}

{{escalation_note}}{{completion_line}}{{acceptance_section}}{{guidance}}
<!-- @end -->

<!-- @section: node_report_completion_line -->
<!-- 变量：completion_md_path, completion_json_path -->
- **标准节点完成交付件**：`{{completion_md_path}}`（结构化 JSON：`{{completion_json_path}}`）
<!-- @end -->

<!-- @section: node_report_escalation_note -->
<!-- 变量：orig_node, orig_status, node_key -->
- **上级转报说明**：原直接父级 `{{orig_node}}` 当前处于 `{{orig_status}}` 状态，无法唤醒，本完成通知已自动转报给当前上级编排（如需恢复，请先恢复直接父级 `{{orig_node}}`，禁止跨层直接恢复子节点 `{{node_key}}`）。
<!-- @end -->

<!-- @section: node_report_guidance_unpassed -->
<!-- 变量：output, node_status, node_key -->
- **工具客观提示（不替代编排决策）**：该节点通过 `{{output}}` 出口上报并已置为 `{{node_status}}`（存在未通过检查项）；请审阅完成交付件后决定继续推进已激活下游，或执行 `zf node rework --target {{node_key}} --reason "..."` / `zf dispatch resume --target {{node_key}} --message "..."`。
<!-- @end -->

<!-- @section: node_report_guidance_passed -->
<!-- 变量：node_status, output, node_key -->
- **工具客观提示（不替代编排决策）**：全部客观检查项已通过，该节点已自动置为 `{{node_status}}` 并激活 `{{output}}` 出口路由；请先执行 `zf flow status` 查看新就绪下游节点并继续推进，若审阅后不满意可随时执行 `zf node rework --target {{node_key}} --reason "..."` 要求返工。
<!-- @end -->

<!-- @section: acceptance_verdict_integrity -->
未通过（受管文件完整性校验异常）
<!-- @end -->

<!-- @section: acceptance_verdict_incomplete -->
未通过（缺少必填交付产物）
<!-- @end -->

<!-- @section: acceptance_verdict_review -->
未通过（人工审核交付件缺失或已随新版本失效）
<!-- @end -->

<!-- @section: acceptance_verdict_children -->
未通过（子工作流存在未完成子节点）
<!-- @end -->

<!-- @section: acceptance_verdict_empty -->
通过（本节点无声明交付产物）
<!-- @end -->

<!-- @section: acceptance_verdict_passed -->
通过（全部交付产物、审核交付件与子节点均核验通过）
<!-- @end -->

<!-- @section: acceptance_verdict_line -->
<!-- 变量：passed, verdict -->
- **工具自动验收结论**：`passed={{passed}}`（{{verdict}}）
<!-- @end -->

<!-- @section: acceptance_inherited -->
<!-- 变量：nodes -->
- **自动继承子产物来源（零拷贝引用）**：`{{nodes}}`
<!-- @end -->

<!-- @section: acceptance_summary -->
<!-- 变量：required, registered, missing -->
- **交付产物清单**：必填 `{{required}}` 项，已交付 `{{registered}}` 项，缺失 `{{missing}}` 项
<!-- @end -->

<!-- @section: acceptance_items_head -->
<!-- 变量：registered, required, missing, optional -->
- **交付产物明细**（必填 `{{registered}}/{{required}}` 已交付，缺失 `{{missing}}`，可选已交付 `{{optional}}`）：
<!-- @end -->

<!-- @section: acceptance_item -->
<!-- 变量：artifact_key, required_tag, inherit_suffix, status_tag, version_suffix -->
  - `{{artifact_key}}` ({{required_tag}}{{inherit_suffix}})：{{status_tag}}{{version_suffix}}
<!-- @end -->

<!-- @section: acceptance_tampered -->
<!-- 变量：files -->
- **完整性异常文件**：`{{files}}`
<!-- @end -->

<!-- @section: acceptance_reviews_head -->
- **人工审核交付件核验**：
<!-- @end -->

<!-- @section: acceptance_review_item -->
<!-- 变量：artifact_key, status, path_suffix, open_blockers_count -->
  - `{{artifact_key}}`：`{{status}}`{{path_suffix}}（未解决 Blocker: {{open_blockers_count}}）
<!-- @end -->

<!-- @section: acceptance_children -->
<!-- 变量：done, total, incomplete_suffix -->
- **子工作流子节点递归核验**：`{{done}}/{{total}}` 完成{{incomplete_suffix}}
<!-- @end -->

<!-- @section: acceptance_children_incomplete -->
<!-- 变量：nodes -->
（未完成：`{{nodes}}`）
<!-- @end -->

<!-- @section: acceptance_suggest_tampered -->
<!-- 变量：files -->
- **自动验收建议**：检测到受管交付件完整性异常（tampered={{files}}），禁止推进，请先核查。
<!-- @end -->

<!-- @section: acceptance_suggest_missing -->
<!-- 变量：missing, from_run_id, from_node_key -->
- **自动验收建议**：仍有缺失必填交付产物 `{{missing}}`，请勿标记节点完成，使用 `zf agent send --to {{from_run_id}}` 或 `zf dispatch resume --target {{from_node_key}} --session {{from_run_id}} --message "..."` 唤醒该节点补齐。
<!-- @end -->

<!-- @section: acceptance_hint_completed -->
<!-- 变量：from_node_key, output -->
- **自动检查提示**：客观检查已全部通过，节点 `{{from_node_key}}` 已自动标记为 `completed` 并按出口 `{{output}}` 激活下游路由；请审阅交付件后通过 `zf flow status` 派发已就绪下游节点，若质量或目标不符可调用 `zf node rework --target {{from_node_key}} --reason "..."` 触发返工。
<!-- @end -->

<!-- @section: acceptance_hint_pending -->
<!-- 变量：from_node_key, output -->
- **自动检查提示**：交付件与检查结果已附带，编排 Agent 可独立决策调用 `zf node accept --target {{from_node_key}} --output {{output}}` 或 `zf node rework --target {{from_node_key}} --reason "..."`。
<!-- @end -->

<!-- @section: node_blocked -->
<!-- 变量：node_key, node_title, reason, source_label, sender_run_ref -->
[ZeroFlow 节点阻断通知] 节点 `{{node_key}}`（{{node_title}}）已阻断，任务无法继续推进！
- **节点**：`{{node_key}}`
- **阻断原因**：{{reason}}
- **阻断来源**：{{source_label}}
- **会话 ID (`run_id`)**：`{{sender_run_ref}}`
- **节点状态**：`blocked`（任务阻断，**严禁视为节点完成**）
- **处理要求（严禁误判完成）**：
  - 该节点因阻断而停止，**不是任务完成**，严禁调用 `zf node accept` 将节点 `{{node_key}}` 标记为完成；
  - 阻断原因（环境问题、外部依赖、人工打断等）未解除前，**不要反复重试或重新派发**该节点，避免无效消耗；
  - 请通过 `zf_ask` 向人类汇报阻断原因并等待处理；待阻断解除后，再调用 `zf dispatch resume --target {{node_key}} --session {{sender_run_ref}} --message "<自定义唤醒提示词>"` 恢复执行（`--message` 可指定该节点续跑时收到的唤醒提示词）。
<!-- @end -->

<!-- @section: node_blocked_source_human -->
人工打断（用户主动停止）
<!-- @end -->

<!-- @section: node_blocked_source_agent -->
节点 Agent 主动上报（zf node block）
<!-- @end -->

<!-- @section: node_incomplete_exit -->
<!-- 变量：node_key, node_title, run_id, vendor_session_id, summary_line, handling -->
[ZeroFlow 节点未收口退出通知] 节点 `{{node_key}}` ({{node_title}}) 进程已结束，但经提醒后仍未执行 `zf node finish` 生成完成交付件！
- **会话 ID (`run_id`)**：`{{run_id}}`
- **Runtime 会话 ID**：`{{vendor_session_id}}`
- **结束状态 (`exit_status`)**：`incomplete_exit`（未收口退出，**严禁视为节点完成**）
{{summary_line}}{{handling}}
<!-- @end -->

<!-- @section: node_incomplete_exit_summary -->
<!-- 变量：summary -->
- **最后输出摘要**：{{summary}}
<!-- @end -->

<!-- @section: node_incomplete_exit_handling -->
<!-- 变量：node_key, run_id -->
- **处理要求（严禁误判完成）**：该节点尚未通过 `zf node finish` 主动收口，**绝对不可视为节点完成**。请调用 `zf dispatch resume --target {{node_key}} --session {{run_id}} --message "请执行 zf node finish 完成收口"` 唤醒其收口，或调用 `zf_ask` 向人类汇报并请求介入。
<!-- @end -->

<!-- @section: node_failed -->
<!-- 变量：node_key, node_title, run_id, vendor_session_id, error_line, summary_line, output_line, handling -->
[ZeroFlow 节点异常中止通知] 节点 `{{node_key}}` ({{node_title}}) 因错误中止，未正常完成！
- **会话 ID (`run_id`)**：`{{run_id}}`
- **Runtime 会话 ID**：`{{vendor_session_id}}`
- **结束状态 (`exit_status`)**：`failed`（发生错误导致的暂停/异常中止，非正常结束）
{{error_line}}{{summary_line}}{{output_line}}{{handling}}
<!-- @end -->

<!-- @section: node_failed_error -->
<!-- 变量：error -->
- **错误原因**：{{error}}
<!-- @end -->

<!-- @section: node_failed_summary -->
<!-- 变量：summary -->
- **输出摘要**：{{summary}}
<!-- @end -->

<!-- @section: node_failed_output -->
<!-- 变量：output, summary -->
- **节点选择出口**：`{{output}}`（摘要：{{summary}}）
<!-- @end -->

<!-- @section: node_failed_handling -->
<!-- 变量：node_key, run_id -->
- **处理要求（严禁误判完成）**：该节点是因为运行错误而中止（例如模型不可用、CLI 报错、配额受限或超时），**绝对不是任务完成**！**严禁**调用 `zf node accept` 将节点 `{{node_key}}` 标记为完成（即使该节点无必填交付产物也绝不可视为完成）。请先根据上述错误原因排查，必要时调用 `zf_ask` 向人类汇报故障并确认后续方案，待故障解决后再调用 `zf dispatch resume --target {{node_key}} --session {{run_id}} --message "..."` 或 `zf agent send --to {{run_id}}` 恢复重试。
<!-- @end -->

<!-- @section: finish_nudge -->
<!-- 变量：nudge_count, max_nudges, node_key -->
[ZeroFlow 收口提醒 {{nudge_count}}/{{max_nudges}}] 节点 `{{node_key}}` 本回合已结束，但尚未执行 `zf node finish` 生成标准节点完成交付件并汇报上级编排。
- **请立即行动**：执行 `zf node finish --output <exit> --summary "..."` 完成收口（交付件校验与汇报由 `zf node finish` 负责）；否则本会话将被标记为 `incomplete_exit`（未收口退出）上报上级。
- **若任务确实被阻断**（环境问题、外部依赖或人工打断而无法继续）：不要伪装完成，请执行 `zf node block --reason "<具体阻断原因>"` 上报阻断并结束回合。
<!-- @end -->

<!-- @section: approval_wake -->
<!-- 变量：approval_id, tool_short_name, output_json -->
人类已完成审批单 `{{approval_id}}`（`{{tool_short_name}}`）的回复，工具返回裁决结果如下：
```json
{{output_json}}
```
请基于以上审批结果继续完成当前任务。
<!-- @end -->

<!-- @section: incoming_message_footer -->
<!-- 变量：message_id, kind, from_node_key, from_run_id, output_line, reply_line -->
---

### ZeroFlow Agent 消息通知
- **消息 ID**：`{{message_id}}`（类型：`{{kind}}`）
- **发送者节点**：`{{from_node_key}}`（会话 ID：`{{from_run_id}}`）
{{output_line}}{{reply_line}}
<!-- @end -->

<!-- @section: incoming_message_output -->
<!-- 变量：output -->
- **选择出口**：`{{output}}`
<!-- @end -->

<!-- @section: incoming_message_reply -->
<!-- 变量：from_node_key, from_run_id -->
- **回复/追问方式**：如需唤醒该节点原会话补齐或追问，请执行 `zf dispatch resume --target {{from_node_key}} --session {{from_run_id}} --message "..."`。
<!-- @end -->

<!-- @section: rework_notice -->
<!-- 变量：node_key, rework_count, max_reworks -->
注意：目标 `{{node_key}}` 当前处于第 {{rework_count}}/{{max_reworks}} 次定向返工，请务必修复以下问题后重新登记新版本交付件。
<!-- @end -->

<!-- @section: rework_escalation -->
<!-- 变量：escalation_after -->
**[连续返工升级警示]** 已连续返工达到升级阈值（{{escalation_after}} 轮），严禁继续在原假设上打补丁！请从第一性原理重新核查根因与架构/接口契约，并记录 `zf ledger add --kind escalation --summary "..."`。
<!-- @end -->

<!-- @section: rework_circuit_break -->
<!-- 变量：无 -->
**[熔断预警]** 下一轮将触达返工上限；若仍无法根治，严禁强行宣称通过，请通过 `error` 出口或 `zf_ask` 上报裁决。
<!-- @end -->

<!-- @section: rework_open_threads_intro -->
<!-- 变量：无 -->
请逐条处理以下尚未关闭（Open）的 Gerrit 行级评审批注
<!-- @end -->

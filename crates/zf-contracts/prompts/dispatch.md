# ZeroFlow 派发与启动提示词模板（dispatch.md）

本文件中的分段由 `crates/zf-orchestrator/src/orchestrator.rs` 在派发节点、唤醒会话或启动顶层编排回合时拼入用户提示词。
这些文本是 Agent 每个回合**最先看到**的内容，修改前请同时阅读 `builtins/skills/zf-orchestrator/SKILL.md` 与 `builtins/skills/zf-core/SKILL.md`，确保措辞一致。

## 约定

- 分段以 `<!-- @section: 名称 -->` 开始、`<!-- @end -->` 结束；分段内首尾空白会被自动裁剪。
- `{{变量}}` 为占位符；未提供的变量渲染为空串。
- 列表类内容（交付件、出口、子节点）由 Rust 渲染后以单个变量传入（如 `{{artifacts_block}}`）。

<!-- @section: task_node -->
<!-- 变量：brief, node_key, node_title, run_id, parent_orchestrator, parent_run_id, user_request_block, artifacts_block, outputs_block, finish_hint -->
{{brief}}

---
### ZeroFlow 节点执行上下文
- **当前节点**：`{{node_key}}` ({{node_title}})
- **本 Agent 会话 ID (`run_id`)**：`{{run_id}}`
- **派发者（上一级编排 Agent）**：`{{parent_orchestrator}}`（会话 ID：`{{parent_run_id}}`）
{{user_request_block}}{{artifacts_block}}{{outputs_block}}- **执行与收口提示**：{{finish_hint}}
<!-- @end -->

<!-- @section: task_node_user_request -->
<!-- 变量：user_request -->
- **用户原始任务要求**：
  {{user_request}}
<!-- @end -->

<!-- @section: task_node_artifacts_head -->
- **节点要求交付件**：
<!-- @end -->

<!-- @section: task_node_artifact_item -->
<!-- 变量：name, artifact_type, required_tag, path, template_suffix -->
  - `{{name}}` ({{artifact_type}}, {{required_tag}}, path=`{{path}}`{{template_suffix}})
<!-- @end -->

<!-- @section: task_node_outputs -->
<!-- 变量：ports -->
- **可选完成出口**：{{ports}}
<!-- @end -->

<!-- @section: task_node_finish_hint -->
<!-- 变量：无 -->
启动后先执行 `zf context` 核对目标与模板；全部必填交付件通过 `zf artifact register` 登记（如需人工审核，先主动调用 `zf_review_request` 或 `zf review request` 取得 `approved` 审核件）后，执行 `zf node finish --output <exit> --summary "..."` 向上级汇报所选出口。若因环境问题、外部依赖或人工打断确实无法继续，请执行 `zf node block --reason "<阻断原因>"` 上报阻断（不要伪装完成或反复重试）。
<!-- @end -->

<!-- @section: sub_workflow -->
<!-- 变量：brief, node_key, node_title, run_id, parent_orchestrator, parent_run_id, is_dynamic, plan_source_suffix, user_request_block, children_block, edges_block, outputs_block, inherited_block, scope_hint -->
{{brief}}

---
### ZeroFlow 子工作流编排上下文
- **负责工作流节点**：`{{node_key}}` ({{node_title}})
- **本子编排会话 ID (`run_id`)**：`{{run_id}}`
- **上一级编排 Agent（唯一回报对象）**：`{{parent_orchestrator}}`（会话 ID：`{{parent_run_id}}`）
- **动态拆分模式**：`{{is_dynamic}}`{{plan_source_suffix}}
{{user_request_block}}{{children_block}}{{edges_block}}{{outputs_block}}{{inherited_block}}- **子工作流作用域与收口提示**：{{scope_hint}}
<!-- @end -->

<!-- @section: sub_workflow_plan_source -->
<!-- 变量：plan_source -->
（上游计划来源：`{{plan_source}}`）
<!-- @end -->

<!-- @section: sub_workflow_children_head -->
- **内部子节点列表**：
<!-- @end -->

<!-- @section: sub_workflow_child_item -->
<!-- 变量：node_key, title, kind, status -->
  - `{{node_key}}` ({{title}}, kind=`{{kind}}`, status=`{{status}}`)
<!-- @end -->

<!-- @section: sub_workflow_edges_head -->
- **内部路由边**：
<!-- @end -->

<!-- @section: sub_workflow_edge_item -->
<!-- 变量：source, output, target -->
  - `{{source}}`:[{{output}}] -> `{{target}}`
<!-- @end -->

<!-- @section: sub_workflow_outputs -->
<!-- 变量：ports -->
- **本子工作流出口**：{{ports}}
<!-- @end -->

<!-- @section: sub_workflow_inherited -->
<!-- 变量：artifacts -->
- **自动继承的子交付产物（无需重复拷贝，返回时工具自动验收汇报）**：{{artifacts}}
<!-- @end -->

<!-- @section: sub_workflow_scope_hint -->
<!-- 变量：node_key, parent_orchestrator -->
仅编排 `{{node_key}}` 内部子节点（使用 `zf flow status` / `zf dynamic expand` / `zf dispatch run` / `zf node accept`）；派发子节点后可直接结束本回合等待子节点自动唤醒（期间不会误报给上级）；仅当内部 `{{node_key}}/end` 全部完成时，执行 `zf node finish --output <exit> --summary "..."` 向直接上级 `{{parent_orchestrator}}` 回报（切勿执行 `zf flow archive`）；遇到无法自行解决的阻断（环境问题、外部依赖等）时先用 `zf node block --reason "<阻断原因>"` 上报阻断并等待处理。
<!-- @end -->

<!-- @section: orchestrator_turn -->
<!-- 变量：workflow_name, flow_id, flow_status, run_id, ready_nodes, pending_approvals, history_block, user_section -->
工作流 `{{workflow_name}}` ({{flow_id}}) 状态：`{{flow_status}}`；本编排会话：`{{run_id}}`；就绪节点：{{ready_nodes}}；待审批：{{pending_approvals}}。{{history_block}}
请先在终端执行 `zf flow status` 核对状态，按 `zf-orchestrator` 规范通过 `zf dispatch run` / `zf node accept` / `zf node rework` / `zf flow archive` 推进；需向人类提问时调用 `zf_ask`（或 `zf ask`）。

用户消息：
{{user_section}}
<!-- @end -->

<!-- @section: orchestrator_turn_sim -->
<!-- 变量：user_section, flow_id, run_id, ready_nodes -->
{{user_section}}

---
[ZeroFlow 编排上下文] flow={{flow_id}}, run_id={{run_id}}, ready={{ready_nodes}}
<!-- @end -->

<!-- @section: orchestrator_turn_history -->
<!-- 变量：state_header -->

[跨会话恢复包]
{{state_header}}
<!-- @end -->

<!-- @section: state_header_completed -->
<!-- 变量：nodes -->
- 严禁重跑已完成节点：{{nodes}}
<!-- @end -->

<!-- @section: state_header_checkpoint -->
<!-- 变量：checkpoint_id, summary -->
- 最新检查点 `{{checkpoint_id}}`：{{summary}}
<!-- @end -->

<!-- @section: state_header_ruling -->
<!-- 变量：summary -->
- 既有裁决：{{summary}}
<!-- @end -->

<!-- @section: state_header_next_action -->
<!-- 变量：command -->
- 推荐下一步：`{{command}}`
<!-- @end -->

<!-- @section: state_header_node -->
<!-- 变量：node_key, title, attempts, rework_count -->
- 节点：`{{node_key}}`（{{title}}），当前尝试第 {{attempts}} 次，返工 {{rework_count}} 次
<!-- @end -->

<!-- @section: state_header_node_error -->
<!-- 变量：error -->
- 上一轮执行失败原因（请规避并继续推进）：{{error}}
<!-- @end -->

<!-- @section: dispatch_receipt -->
<!-- 变量：node_key -->
已异步派发节点 `{{node_key}}`，任务完成后将由 ZeroFlow 自动回传结果（或由节点主动通过 `zf agent send` 发送消息）并唤醒你。
<!-- @end -->

<!-- @section: resume_default_message -->
<!-- 变量：无 -->
请基于既有进度与上下文继续完成当前节点任务，补齐缺失交付件并回报结果。
<!-- @end -->

<!-- @section: transcript_dispatch_header_task -->
<!-- 变量：dispatcher_label, run_id -->
节点任务派发（来自 `{{dispatcher_label}}` · 会话 `{{run_id}}`）
<!-- @end -->

<!-- @section: transcript_dispatch_header_workflow -->
<!-- 变量：dispatcher_label, run_id -->
子工作流编排派发（来自 `{{dispatcher_label}}` · 会话 `{{run_id}}`）
<!-- @end -->

<!-- @section: transcript_resume_header_task -->
<!-- 变量：dispatcher_label, run_id -->
唤醒节点续跑（来自 `{{dispatcher_label}}` · 会话 `{{run_id}}`）
<!-- @end -->

<!-- @section: transcript_resume_header_workflow -->
<!-- 变量：dispatcher_label, run_id -->
唤醒子工作流编排（来自 `{{dispatcher_label}}` · 会话 `{{run_id}}`）
<!-- @end -->

<!-- @section: dispatch_failed_unregistered_runtime -->
<!-- 变量：node_key, error -->
派发节点 `{{node_key}}` 执行未完成：{{error}}。
提示：若本机未登录对应外部 CLI，可在「运行时」页面扫描或切换为可用 Runtime。
<!-- @end -->

<!-- @section: no_ready_nodes_pending_approvals -->
<!-- 变量：count, approvals -->
当前无就绪节点，工作流正等待人类处理 {{count}} 个审批项（{{approvals}}）。
<!-- @end -->

<!-- @section: no_ready_nodes -->
<!-- 变量：flow_status -->
当前没有就绪待执行节点（工作流状态：`{{flow_status}}`）。
<!-- @end -->

<!-- @section: flow_status_line -->
<!-- 变量：workflow_name, flow_id, flow_status, runtime_id, model_suffix, session_label, ready_nodes, pending_approvals, rework_total -->
工作流 `{{workflow_name}}` ({{flow_id}}) 当前状态：`{{flow_status}}`；当前运行时：`{{runtime_id}}`{{model_suffix}}（会话：`{{session_label}}`）；就绪/返工待派发节点：{{ready_nodes}}；待人类审批：{{pending_approvals}}；累计返工次数：{{rework_total}}。
<!-- @end -->

<!-- @section: orchestrator_turn_attachments_only -->
<!-- 变量：无 -->
请查看并分析用户上传的附件。
<!-- @end -->

<!-- @section: orchestrator_followup_attachments_only -->
<!-- 变量：无 -->
请查看并处理用户追加上传的附件。
<!-- @end -->

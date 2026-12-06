---
name: zf-node-execution-protocol
description: 当你作为工作流中的执行节点 Agent 被编排 Agent 派发执行具体任务、登记交付件并向直接上级编排 Agent 回报完成消息与选择出口时必须使用本技能。
---

# ZeroFlow 节点执行与回报协议

## 核心铁律（Iron Laws）

1. **启动必查状态**：执行任何工作前，先阅读输入提示词并调用 `zf flow status` 与 `zf node info`（或对应 MCP `zf_flow_status` / `zf_node_info`），明确用户原始需求、上游已完成交付件、本节点必填交付件清单与合法出口列表。
2. **严禁直接写入 `.zeroflow/`**：所有文档或二进制产物先写入 `$ZF_STAGE_DIR`，通过 `zf artifact register` 登记；代码修改通过 `zf artifact register --from-git` 登记。
3. **允许内部善用原生子代理，但收口必须统一**：你可以在当前节点内按需调用 Runtime 原生子代理（如 Explore / Agent / Task）辅助代码库探索、并行分析或独立自查；但所有交付件登记与完成上报必须由你本人通过 `zf` CLI / MCP 统一完成。
4. **完成后只向直接派发你的上一级编排 Agent 回报**：严禁尝试直接联系用户越权推进流程，也严禁调用 `zf dispatch *` 或 `zf flow archive`；必须通过 `zf node report` 发送完成消息、交付内容摘要与所选出口。

---

## 标准节点执行闭环

### 1. 启动与上下文装配
1. 解析输入提示词中编排 Agent 传递的任务要求与用户原始需求。
2. 调用 `zf node info`（或 `zf_node_info`）查看：
   - `declared_artifacts`：本节点所有必填/可选交付件的 `name`、`type`、`path`、`template`；
   - `outputs`：合法出口 ID 与含义（如 `next`、`error`、自定义分支）；
   - `parent_orchestrator`：你的唯一回报对象。
3. 调用 `zf artifact list --latest-only` 查看上游已登记交付件，并按需通过 `zf artifact recall --target <node.artifact> --level summary|section|full` 渐进式拉取上游上下文。

### 2. 执行核心工作
- 遵循当前节点挂载的领域方法论 Skill（如 `sp-brainstorming`、`sp-architecture-design`、`sp-writing-plans`、`sp-test-driven-development`、`sp-systematic-debugging`、`sp-code-review`、`sp-verification-before-completion`）。
- 遇到必须人类拍板的歧义或越权操作，严禁在普通文本里停下来提问，必须通过 `zf ask` 或 `zf permission request` 提交审批中心。
- 如遇多文件调研、复杂根因定位或独立代码审查，可按需使用原生子代理并行加速，再由你综合核实结论。

### 3. 交付件登记与自查
1. 对本节点声明的**每一个必填交付件**执行登记：
   - Markdown / 二进制：`zf artifact register --name <name> --from "$ZF_STAGE_DIR/<file>"`
   - 代码 PatchSet：`zf artifact register --name <name> --from-git`
2. 登记完成后立即自查齐全性：
   - `zf artifact verify --target-node "$ZF_NODE_ID" --completeness-only`
   - 确认 `complete: true` 且 `missing: []`。

### 4. 选择出口并向直接上级编排 Agent 主动发送消息回报
完成全部必填交付件登记后，主动通过通用 Agent 消息工具（指定环境变量 `$ZF_PARENT_RUN_ID` 中的派发者会话 ID）或 `zf node report` 将完成消息、交付内容及选择的出口发回给直接派发你的上级编排 Agent：
- 通用消息 CLI（推荐，指定目标会话 ID）：
  ```bash
  zf agent send \
    --to "$ZF_PARENT_RUN_ID" \
    --output next \
    --message "已完成 <任务摘要>，已登记交付件：<artifact 列表>，验证结果：<关键证据>。"
  ```
- 或节点上报 CLI（内部自动转发消息给派发者会话）：
  ```bash
  zf node report \
    --output next \
    --summary "已完成 <任务摘要>，已登记交付件：<artifact 列表>，验证结果：<关键证据>。"
  ```
- MCP（`zf_agent_send` / `zf_node_report`）：
  ```json
  {
    "to_session": "<parent_run_id>",
    "output": "next",
    "message": "已完成 <任务摘要>，已登记交付件：<artifact 列表>，验证结果：<关键证据>。",
    "artifacts": ["<node_key>.<artifact_name>"]
  }
  ```
- **防重复通知语义**：一旦你主动向派发者发送了消息，ZeroFlow 会标记本次回合已回报，退出时**不会**再次自动发送完成通知；若你未主动发送，退出时 ZeroFlow 会自动将你的完成结果与交付件检查发给上级编排 Agent。
- **审批与评审阻塞语义**：调用 `zf ask`、`zf permission request`、`zf review submit` 时，会在对话页面即时弹出交互选择框并**阻塞等待人类审批完成后再返回**，无需自行轮询。
- **出口选择准则**：
  - 正常完成且满足验收标准：选择 `next`（或对应正向业务分支 ID）；
  - 审查发现 Critical/Important 阻断缺陷、测试失败或上游方案存在不可调和冲突需退回返工：选择 `error`（并在 `message`/`summary` 中清晰给出失败证据与归因，同时仍须把诊断/审查/测试报告交付件登记齐全！）。

### 5. 被编排 Agent 发消息/唤醒打回时
如果编排 Agent 检查发现缺失交付件或触发返工，通过 `zf agent send --to <你的 run_id>` 或 `zf dispatch resume` 重新唤醒了你（保留同一会话上下文）：
1. 仔细阅读唤醒消息与任何尚未关闭的 Gerrit 评审批注；
2. 针对性补齐缺失交付件或修复问题，重新调用 `zf artifact register` 递增版本号；
3. 再次执行 `zf artifact verify --target-node "$ZF_NODE_ID" --completeness-only` 确认齐全；
4. 重新调用 `zf agent send --to "$ZF_PARENT_RUN_ID" --output <port> --message "<补齐/修订说明>"`（或 `zf node report`）向上级编排 Agent 回报。

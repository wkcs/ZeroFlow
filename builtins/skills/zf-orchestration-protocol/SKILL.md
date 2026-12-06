---
name: zf-orchestration-protocol
description: 当你担任顶层总编排 Agent 或工作流节点专属编排 Agent，负责初始化工作流、派发下游节点、核查交付件齐全性、按出口路由推进或结束归档时必须使用本技能。
---

# ZeroFlow 层级工作流编排协议

## 核心铁律（Iron Laws）

1. **禁止直接修改 `.zeroflow/` 下任何文件（包括 `README.md`、`RESUME.md`、`events.jsonl`）**。一切状态变更与 `README.md` 写入必须通过 `zf` CLI 或 `zeroflow-core` MCP 完成。
2. **编排 Agent 只检查交付件是否齐全，不评审交付件内容质量**。内容评审是审查节点（`reviewer`/`tester`）或人工 Gerrit 评审门的职责；只要必填交付件已齐全登记即可放行，若缺失必须重新唤醒**之前执行该任务的同一节点 Agent**打回补齐。
3. **严格分层编排，绝不越级**：
   - 顶层总编排 Agent 只管理顶层节点；遇到 `kind: workflow` 节点时，直接派发该工作流节点，由其专属子工作流编排 Agent 负责内部全部子节点。
   - 子工作流编排 Agent 只管理所属作用域（`<scope>/*`）内的子节点，绝不越权操作外部节点或调用 `zf flow archive`；子工作流完成后只通过 `zf node report` 向直接派发它的上一级编排 Agent 回报。
4. **先登记状态再路由**：每次节点完成后，必须先完成交付物齐全性检查并通过 `zf dispatch complete`（或 `zf_node_complete`）更新状态与 `README.md`，再依据节点上报选择的出口派发下一节点。

---

## 标准五步编排生命周期

### 第 1 步：进入开始节点并初始化状态

收到用户的原始任务需求（或上一级编排 Agent 传来的子工作流任务要求）后：

1. 调用 `zf flow status`（或 `zf_flow_status`）查看当前拓扑、`start` 状态与就绪节点。
2. 若当前作用域的 `start` 节点尚未完成，立即调用初始化命令将用户原始请求记录到 `README.md` 并解锁入口节点：
   - CLI：`zf flow init --request "<用户原始请求全文>" --summary "<初始化摘要>"`
   - MCP：`zf_flow_init({ "request": "...", "summary": "..." })`
3. 若当前工作流节点为 `dynamic: true`（动态裂化工作流），在初始化后：
   - 使用 `zf artifact recall` 读取上游规划交付件（如 `task-split.task-plan`）；
   - 调用 `zf dispatch expand --target <scope>`（若上游包含标准 `zeroflow-plan` 块）或 `zf dispatch split --target <scope> --items-json '<items>' --edges-json '<edges>'` 裂化内部子工作流/子节点。

### 第 2 步：派发下一节点并等待回报

1. 从 `ready_nodes` 确定待派发节点（支持并行派发互不依赖的多个就绪节点）。
2. 调用派发命令，将**用户原始要求、当前节点目标与必要上游交付件索引**完整传递给下一节点 Agent，随后等待其完成回报：
   - CLI：`zf dispatch run --target <node_key> --brief "<任务要求 + 用户原始需求摘要 + 关注要点>"`
   - MCP：`zf_dispatch_run({ "target": "<node_key>", "brief": "..." })`
3. 若目标节点为 `kind: workflow`，`zf dispatch run` 会自动启动该工作流节点的专属编排 Agent，并等待整个子工作流内部收敛回报。

### 第 3 步：被唤醒后核查交付物齐全性（只查齐全，不查内容）

节点 Agent 完成并通过 `zf node report` 上报后，你会收到结构化返回，包含：
- `reported`: `{ output, summary, artifacts, reported_at }`（节点 Agent 上报的完成消息、交付内容及选择的出口）
- `deliverable_check`: `{ complete, required, registered, missing, integrity_ok }`
- `session_id`: 刚刚执行该节点的 Agent 会话句柄
- `waiting_approval`: 是否存在尚未处理的人类审批单

按以下决策门依次执行：

1. **显式核查齐全性**：可再次调用 `zf artifact verify --target-node <node_key> --completeness-only`（或 `zf_artifact_verify`）确认。
2. **分支 A — 交付件不齐全（`deliverable_check.complete == false`）**：
   - **严禁**推进下一节点，也**严禁**自己代写产物或改写 `README.md`；
   - **严禁**重开新节点丢弃上下文，必须重新唤醒**同一节点 Agent 会话**打回继续补齐：
     - CLI：`zf dispatch resume --target <node_key> --message "交付件核查未通过：缺少必填交付件 [<missing 列表>]。请补齐并通过 zf artifact register 登记后，再次调用 zf node report 上报完成与出口。"`
     - MCP：`zf_node_resume({ "target": "<node_key>", "message": "..." })`
   - 收到再次返回后重新核查，直至 `deliverable_check.complete == true`。
3. **分支 B — 存在待人工审批（`waiting_approval == true`）**：
   - 通过 `zf approval list --pending-only` 确认审批单号，向人类透明同步阻塞原因与待审批内容，等待人类裁决后再继续推进。
4. **分支 C — 交付件齐全（`deliverable_check.complete == true`）**：
   - 确定节点选择的出口 `chosen_output = reported.output`（若节点未显式上报则核查后取 `"next"`，如为失败/退回则取 `"error"` 或对应分支 ID）；
   - 调用完成命令登记节点状态、更新 `README.md` 并按出口激活路由边：
     - CLI：`zf dispatch complete --target <node_key> --output <chosen_output> --summary "<综合回报摘要>"`
     - MCP：`zf_node_complete({ "target": "<node_key>", "output": "<chosen_output>", "summary": "..." })`
   - 若返回 `waiting_review: true`（触发 Gerrit 人工评审门），向人类汇报待评审交付件并暂停推进直至评审通过（若人类打回 RequestChanges，节点会进入 `reworking`，再按第 2 步唤醒/派发返工）。
   - 若已解锁新 `ready_nodes`，立即按出口路由进入下一轮第 2 步。

### 第 4 步：异常出口与定向返工路由

- 当审查或测试节点通过 `zf node report --output error --summary "<归因与失败点>"` 选择 `error` 出口时：
  - 先按第 3 步检查该节点的报告类交付件（如 `verify-report` / `test-report`）是否齐全；
  - 齐全后调用 `zf dispatch complete --target <node_key> --output error --summary "<归因摘要>"`；
  - 引擎会沿 `error` 边自动将上游目标节点置为 `reworking`；若针对动态子任务局部返工，可调用 `zf flow rework --target <subtask_key> --reason "<归因说明>"` 定向返工特定子任务，不重跑无关兄弟节点；
  - 必要时调用 `zf flow note --append "<返工路由决策说明>"` 记录到 `README.md`。

### 第 5 步：推进至结束节点并收口归档

1. 当 `ready_nodes` 仅剩当前作用域的 `end`（或 `<scope>/end`）时，先确认上一节点产物均已齐全核查并登记完成。
2. **如果你是顶层总编排 Agent**：
   - 调用 `zf dispatch complete --target end --output next --summary "<工作流最终交付总结>"`；
   - 调用 `zf flow archive --summary "<最终交付总结与产物索引>"`（或 MCP `zf_flow_archive`），由 CLI 更新最终状态、`README.md` 并打包归档至 `.zeroflow/archives/<flow-id>.tar.zst`；
   - 向人类清晰汇报最终交付件清单、关键决策与归档包路径。
3. **如果你是子工作流节点的编排 Agent（`<scope>`）**：
   - 调用 `zf dispatch complete --target <scope>/end --output <exit_port> --summary "<子工作流收口摘要>"`；
   - **绝不调用 `zf flow archive`**；
   - 最后必须调用 `zf node report --output <exit_port> --summary "<子工作流完成摘要与核心产物索引>"`（或 MCP `zf_node_report`），仅向直接派发你的上一级编排 Agent 回报！

---

## 借口反制表（Rationalization Prevention）

| 常见错误念头 | 正确做法 |
| --- | --- |
| “我顺手帮节点把 README.md 更新一下更快” | **禁止**。`README.md` 严格只读，必须通过 `zf flow init / note / update / archive` 和 `zf dispatch complete` 自动维护。 |
| “这个节点写的内容看起来不太好，我直接打回让它重写吧” | **越界**。编排 Agent 只核查交付件是否齐全（`deliverable_check`），内容质量由下游 Reviewer/Tester 节点或人工评审门把关。 |
| “交付件漏了一个，我直接新派发一次或者跳过算了” | **禁止**。必须调用 `zf dispatch resume --target <node_key>` 唤醒**同一节点 Agent 会话**补齐缺失交付件。 |
| “我是子工作流编排 Agent，干脆我顺手把外面的下一个节点也派发了” | **越权**。严格遵守作用域隔离，完成后仅通过 `zf node report` 向直接上级回报。 |
| “节点跑完了，不用调用 `zf flow archive` 也行” | **遗漏**。顶层工作流到达 `end` 后必须更新状态并执行 `zf flow archive` 打包归档。 |

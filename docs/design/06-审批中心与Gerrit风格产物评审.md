# 06 审批中心与 Gerrit 风格产物评审

ZeroFlow 的 **Approval Hub（审批中心）** 将人机协同收敛为统一入口，彻底替代终端命令行里脆弱的 y/n 确认与杂乱的聊天追问，包含两大核心场景：**AI 提问与权限审批**、**Gerrit 风格产物评审**。

---

## 1. 统一审批领域模型

所有人工待办统一建模为 `ApprovalRequest`，拥有唯一 `approval_id`（如 `apr-20261206-009`）：
1. **`Question`（结构化提问）**：AI 在需求澄清、方案分歧、参数缺失时通过 `zf_ask`（或 `zf ask`）发起。支持单选（`single_select`）、多选（`multi_select`）、确认（`confirm`）与自由文本（`text`）组合表单（最多 4 个聚焦问题，推荐项置顶并带默认值）。
2. **`Permission`（敏感权限确认）**：AI 请求执行超出默认策略的敏感操作（如破坏性 Git 操作、数据库迁移、动态图补丁确认）或 Codex 原生 `requestApproval` 桥接请求。
3. **`PlanGate`（动态子图展开门禁）**：当 `dynamic: true` 节点配置 `approve_plan_before_expand: true` 时，展示解析后的可视化子 DAG 与依赖拓扑，待人类批准后再实例化子任务。
4. **`ArtifactReview`（产物评审）**：节点触发 `review_gate` 时进入评审，**严格仅支持 `markdown` 与 `code` 两类交付件**（`binary` 类型不进入逐行 Diff 评审）。

### 封闭裁决模型（`ApprovalVerdict`）

| 审批类型 | 允许的裁决选项 | 附带数据 |
| --- | --- | --- |
| `Question` | `Answered` \| `Dismissed` | 结构化答案 JSON |
| `Permission` | `AllowOnce` \| `AllowForNode` \| `AllowForFlow` \| `Deny(reason)` | 权限作用域、拒绝原因 |
| `PlanGate` | `Approve` \| `RequestChanges(summary)` \| `Deny(reason)` | 确认展开或打回上游重拆 |
| `ArtifactReview` | `Approve` \| `RequestChanges` \| `Comment` | 总评语 + 行级批注列表（`InlineComment[]`）+ PatchSet 版本号 |

---

## 2. 保活热等待 + 超窗优雅挂起唤醒协议（v3 修订）

为同时满足“人类几秒内回复零重启”与“隔夜/跨桌面重启不超时不丢上下文”（[ADR-006](../adr/ADR-006-长时审批挂起与会话恢复机制.md)），实施双模可靠等待机制：

```mermaid
sequenceDiagram
    participant AI as Agent (Runtime 子进程)
    participant MCP as zf mcp / CLI
    participant Hub as Approval Hub & Engine
    participant UI as 桌面审批面板 & Notifier

    AI->>MCP: 调用 zf_ask / zf_permission_request / zf_node_complete (review_gate)
    MCP->>Hub: 创建 ApprovalRequest (Pending) + 暂停当前 (flow_id, node_key) 看门狗
    Hub->>UI: 推送对话页内联卡片 + 审批中心角标 + zeroflow:notifier 通知

    loop 热等待窗口内（默认 120s，可配置）
        MCP-->>AI: 每 15s 发送 MCP notifications/progress 保活心跳
    end

    alt 场景 A: 人类在热等待窗口内提交裁决
        UI->>Hub: SubmitApprovalDecision
        Hub-->>MCP: 立即返回结构化裁决结果
        MCP-->>AI: 直接作为工具返回值继续当前回合（零重启）
    else 场景 B: 超出热等待窗口（人类暂未响应）
        Hub->>Hub: 节点状态转入 WaitingForApproval，持久化 resume_session_id
        Hub-->>MCP: 返回 status="suspended_waiting_human"（明确指引正常结束本回合等待唤醒，严禁走 error）
        MCP-->>AI: 优雅结束本回合，释放 Runtime 子进程与并发槽位
        Note over Hub,UI: 经过数分钟、数小时甚至桌面重启后...
        UI->>Hub: 人类提交裁决
        Hub->>Hub: 累加 human_turns + 恢复节点状态
        Hub->>AI: 自动用 resume_session_id 唤醒原会话，注入结构化裁决结果续跑
    end
```

### 关键稳定性保障
1. **作用域隔离看门狗**：仅暂停当前等待审批的 `(flow_id, node_key)` 看门狗计时，绝不暂停同工作空间下其他并行节点或工作流的失活检测；
2. **MCP 取消安全**：若客户端在等待期间发送 `notifications/cancelled`，`zf mcp` 立即终止等待协程，而审批单仍保留在审批中心，待人类后续裁决后同样可触发会话唤醒；
3. **会话绑定令牌**：运行令牌绑定 `agent_run_id` 生命周期并支持会话内续期，彻底避免长流程审批恢复后令牌过期。

---

## 3. Gerrit 风格产物评审系统规范（`markdown` & `code`）

### 3.1 PatchSet 与版本对比矩阵
每一次对某交付件执行 `zf_artifact_register`，均在宿主真相库生成不可变 PatchSet 版本（`v1`, `v2`, `v3`, ...）：
- **支持对比任意双版本**：
  - `Base vs Latest`（对 `code` 为基线 vs 最新；对 `markdown` 为空白/上一版本 vs 最新）；
  - `v(N-1) vs vN`（重点验收 AI 是否准确修复了上一轮提出的批注）；
  - 自由选择任意 `vA vs vB`。
- **双模式 Diff 渲染**：
  - 支持 **Unified（单栏合并）** 与 **Split（左右分栏）** 切换；
  - 对 `code` 文件：按变更文件树分组显示增删行数，带语言语法高亮；
  - 对 `markdown` 文件：支持 **「源码行级 Diff + 富文本渲染对照」** 分屏联动，批注锚定在确定性的源码行号上。

### 3.2 行级批注线程模型（`InlineCommentThread`）

```json
{
  "thread_id": "thr_8821",
  "artifact_key": "dev-tasks/auth-module/implement.code-changes",
  "patchset_version": 1,
  "file_path": "crates/auth/src/middleware.rs",
  "side": "new",
  "line_start": 42,
  "line_end": 48,
  "quoted_snippet": "if token.is_empty() { return Ok(next.run(req).await); }",
  "severity": "blocker",
  "status": "open",
  "comments": [
    {
      "author": "human",
      "created_at": "2026-12-06T14:40:00+08:00",
      "body": "空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。"
    }
  ]
}
```

### 3.3 草稿攒批与原子 `Submit Review`
1. 评审者在 Diff 中点击行号添加批注，先作为草稿暂存；
2. 点击右上角 **Submit Review** 选择结论：
   - **`Approve`**：评审通过，解除 `review_gate` 阻塞，推进下游节点；
   - **`Request Changes`**：打回修改，触发该节点进入 `Reworking`（`rework_count + 1`），立即将结构化批注上下文投递并唤醒原执行 Agent 返工；
   - **`Comment`**：仅追加讨论记录，不改变阻塞状态。

### 3.4 结构化回传 AI 的评审负载示例

```markdown
## 人工产物评审结果：Request Changes
- **评审单号**：`apr-20261206-014`
- **交付件**：`dev-tasks/auth-module/implement.code-changes`（评审版本：`v1`）
- **总评**：鉴权中间件存在空 Token 绕过风险，且缺少过期时间单测，请修复后重新登记 `v2`。

### 行级批注清单（共 2 条待解决）
1. **[BLOCKER | `thr_8821`] `crates/auth/src/middleware.rs:42-48`**
   - 引用代码：`if token.is_empty() { return Ok(next.run(req).await); }`
   - 批注：空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。
2. **[SUGGESTION | `thr_8822`] `crates/auth/tests/jwt_test.rs:15`**
   - 批注：请补充 `exp` 过期 1 秒后的拒绝测试用例。

> 修复完成后，请调用 `zf_artifact_register(name="code-changes", from_git=true)` 登记 `v2`，并调用 `zf_node_report` 上报。
```

### 3.5 跨版本线程核销（Resolution）
当 AI 登记 `v2` 并再次触发评审时，评审面板在 `v1 vs v2` 模式下自动将未解决线程重定位到新行号位置，人类确认修复后可点击 `Resolve` 并提交 `Approve`。

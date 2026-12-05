# 06 审批中心与 Gerrit 风格产物评审

ZeroFlow 的 **Approval Hub（审批中心）** 将人机协同收敛为统一入口，彻底替代终端命令行里脆弱的 y/n 确认与杂乱的聊天追问，包含两大核心场景：**AI 提问与权限审批**、**Gerrit 风格产物评审**。

---

## 1. 统一审批领域模型

所有人工待办统一建模为 `ApprovalRequest`，拥有唯一 `approval_id`（如 `apr-20261205-009`）：
1. **`Question`（结构化提问）**：AI 在需求澄清、方案分歧、参数缺失时通过 `zf ask` 发起。支持单选（Radio）、多选（Checkbox）、自由文本、表单字段组合及默认值建议。
2. **`Permission`（敏感权限确认）**：AI 请求执行超出默认沙箱范围的敏感操作（如破坏性 Git 操作、访问特定外部命令、覆盖生产配置、动态图补丁确认、以及 `dynamic_dag` 开启 `approve_plan_before_expand: true` 时的拆分计划审批）。
3. **`ArtifactReview`（产物评审）**：节点或 Step 触发 `review_gate` 或 AI 主动调用 `zf review submit` 提交审批，**严格仅支持 `markdown` 与 `code` 两类交付件**（`binary` 类型不进入逐行 Diff 评审）。

### 封闭裁决模型（`ApprovalVerdict`）

| 审批类型 | 允许的裁决选项 | 附带数据 |
| --- | --- | --- |
| `Question` | `Answered` \| `Dismissed` | 结构化答案 JSON |
| `Permission` | `AllowOnce` \| `AllowForStep` \| `AllowForFlow` \| `Deny(reason)` | 权限作用域、拒绝原因 |
| `ArtifactReview` | `Approve` \| `RequestChanges` \| `Comment` | 总评语 + 行级批注列表（`InlineComment[]`）+ PatchSet 版本号 |

---

## 2. 短热等待 + 长挂起唤醒协议

AI 提问后，人类可能在 10 秒内回复，也可能隔天再打开电脑审批。为兼顾“秒级低延迟”与“长时间不占进程不超时”，采用双模等待策略（[ADR-006](../adr/ADR-006-长时审批挂起与会话恢复机制.md)）：

```mermaid
sequenceDiagram
    participant AI as 执行 Agent (Runtime 子进程)
    participant CLI as zf ask / MCP
    participant Hub as Approval Hub & Engine
    participant UI as 桌面审批面板 & Notifier

    AI->>CLI: 调用 zf ask / permission request
    CLI->>Hub: 创建 ApprovalRequest (Pending) 并等待
    Hub->>UI: 推送桌面角标 + zeroflow:notifier 通知

    alt 场景 A: 人类在热等待窗口 (默认 60s) 内提交裁决
        UI->>Hub: SubmitApprovalDecision
        Hub-->>CLI: 立即返回裁决 JSON
        CLI-->>AI: 作为工具返回值直接继续当前回合 (零重启)
    else 场景 B: 超出热等待窗口 (人类暂未响应)
        Hub->>Hub: 保存当前 Step 的 resume_session_id
        Hub-->>CLI: 返回挂起状态标识 (SUSPENDED_WAITING_HUMAN)
        Hub->>AI: 优雅挂起并释放 Runtime 槽位与并发许可
        Note over Hub,UI: 经过数分钟或数天...
        UI->>Hub: 人类最终在审批面板提交裁决
        Hub->>Hub: 累加 README human_turns + 解锁 Step 状态
        Hub->>AI: 使用 resume_session_id 唤醒会话，注入结构化审批结果
    end
```

---

## 3. Gerrit 风格产物评审系统规范（`markdown` & `code`）

### 3.1 PatchSet 与版本对比矩阵
每一次对某交付件执行 `zf artifact register`，均生成一个不可变 PatchSet 版本（`v1`, `v2`, `v3`, ...）：
- **支持对比任意双版本**：
  - `Base vs Latest`（对 `code` 为基线 vs 最新；对 `markdown` 为空白/上一节点基线 vs 最新）；
  - `v(N-1) vs vN`（**重点模式**：验收 AI 是否准确修复了上一轮提出的批注）；
  - 自由选择任意 `vA vs vB`。
- **双模式 Diff 渲染**：
  - 支持 **Unified（单栏合并）** 与 **Split（左右分栏）** 切换；
  - 对 `code` 文件：基于 `similar`（或后端计算的行级 hunk）按文件树分组显示增删行数，带语言语法高亮；
  - 对 `markdown` 文件：支持 **「源码行级 Diff + 富文本渲染对照」** 视图，批注锚定在确定性的 Markdown 源码行号上，渲染预览同步高亮对应段落。

### 3.2 行级批注线程模型（`InlineCommentThread`）

```json
{
  "thread_id": "thr_8821",
  "artifact_key": "dev-tasks.auth-module.implement.code-changes",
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
      "created_at": "2026-12-05T14:40:00+08:00",
      "body": "空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。"
    }
  ]
}
```

### 3.3 草稿攒批与原子 `Submit Review`
类似 Gerrit：
1. 评审者在 Diff 中点击任意行号或拖拽行区间添加批注，批注先作为 **Draft（草稿）** 暂存在本地；
2. 评审者检查所有文件批注无误后，点击右上角 **Submit Review**，填写总体评审意见并选择结论：
   - **`Approve`**：评审通过，解除 `review_gate` 阻塞，推进下游节点（如存在 `open` 线程但强行 Approve 会提示二次确认）。
   - **`Request Changes`**：打回修改，触发该 Node/Step 进入 `Reworking`（`rework_count + 1`），并立即将全量批注回传给 AI。
   - **`Comment`**：仅发送评论并同步到对话历史，不改变工作流阻断状态。

### 3.4 结构化回传 AI 的评审负载示例

当评审提交 `Request Changes` 时，ZeroFlow 自动唤醒等待中的执行 Agent（或经由编排 Agent 派发返工轮次），并精确投递如下结构化上下文：

```markdown
## 人工产物评审结果：Request Changes
- **评审单号**：`apr-20261205-014`
- **交付件**：`dev-tasks.auth-module.implement.code-changes`（评审版本：`v1`）
- **总评**：鉴权中间件存在空 Token 绕过风险，且缺少过期时间单测，请修复后重新登记 `v2`。

### 行级批注清单（共 2 条待解决）
1. **[BLOCKER | `thr_8821`] `crates/auth/src/middleware.rs:42-48`**
   - 引用代码：`if token.is_empty() { return Ok(next.run(req).await); }`
   - 批注：空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。
2. **[SUGGESTION | `thr_8822`] `crates/auth/tests/jwt_test.rs:15`**
   - 批注：请补充 `exp` 过期 1 秒后的拒绝测试用例。

> 修复完成后，请使用 `zf artifact register --name code-changes --from-git` 登记新版本 `v2`。
```

### 3.5 跨版本线程核销（Resolution）
当 AI 登记 `v2` 并再次触发审批时，评审面板在 `v1 vs v2` 模式下直接将 `thr_8821` 等未解决线程**自动重定位/挂载到对应位置**，人类验收确认修改无误后可点击 `Resolve` 标记线程已解决并最终点击 `Approve`。

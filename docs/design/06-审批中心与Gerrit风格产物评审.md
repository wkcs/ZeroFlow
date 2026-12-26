# 06 审批中心与 Gerrit 风格产物评审

ZeroFlow 的 **Approval Hub（审批中心）** 将人机协同收敛为统一入口，包含两大核心体验：**类 Claude Code `AskUserQuestion` 极简提问与权限审批**、以及 **支持 Markdown 渲染、全站代码高亮与原文内联批注的 Gerrit 风格产物评审台**。

---

## 1. 统一审批领域模型

所有人工待办统一建模为 `ApprovalRequest`，拥有唯一 `approval_id`（如 `apr-20261226-009`）：

1. **`Question`（极简结构化提问，类 Claude Code `AskUserQuestion`）**：AI 在需求澄清或方案分歧时，首选 `zeroflow-ui` MCP 的 `zf_ask`（Cursor CLI 或终端兜底使用 `zf ask`）发起。
2. **`Permission`（敏感权限确认）**：AI 请求执行超出默认策略的敏感操作（如破坏性 Git 操作、数据库迁移、动态图补丁确认）时通过 `zf_permission_request`（或 `zf permission request`）发起。
3. **`PlanGate`（动态子图展开门禁）**：当 `dynamic: true` 节点配置 `approve_plan_before_expand: true` 时，展示解析后的可视化子 DAG 与依赖拓扑，待人类批准后再实例化子任务。
4. **`ArtifactReview`（主动发起的产物评审）**：**不再由引擎在节点完成时自动拉起**，而是由节点 Agent 在登记交付件后**主动调用 `zf_review_request`（或 `zf review request`）**发起。严格仅支持 `markdown` 与 `code` 两类交付件（`binary` 类型不进入逐行批注评审）。

### 1.1 `Question` 极简数据模型与交互（`<AskQuestionPanel>`）

彻底淘汰旧版 `title` + `prompt` + 4 种 `field_type` 的冗余表单，对齐 Claude Code `AskUserQuestion` 的高效设计（同时保留对 SQLite 历史旧记录的反序列化兼容层）：

```typescript
export interface AskOption {
  label: string;        // 简短选项标题（推荐项放首位并标“(推荐)”）
  description: string;  // 一句话说明该选项的含义与取舍
  preview?: string;     // 可选：代码/布局/配置片段预览（用于直观对比方案）
}

export interface AskQuestionItem {
  header: string;         // 短标签芯片（≤12 字，如“鉴权方式”“测试范围”）
  question: string;       // 清晰完整的问题（以问号结尾）
  options: AskOption[];   // 2~4 个选项；UI 永远内置“其他（自定义输入）”，AI 无需手写
  multi_select?: boolean; // 默认 false 单选；true 为多选
}

// ApprovalPayload::Question 新结构
{
  kind: "question",
  questions: AskQuestionItem[] // 1~4 个聚焦问题
}
```

- **同源 CLI 极简语法**：
  - 高频单题（一行零 JSON）：
    ```bash
    zf ask "新接口采用哪种鉴权方式？" \
      -H "鉴权方式" \
      -o "JWT 无状态 (推荐):无需服务端会话存储，便于水平扩展" \
      -o "Session Cookie:支持服务端即时吊销，适合传统 Web"
    ```
    （多选加 `-m` / `--multi`；不写 `:` 则 `description` 为空）
  - 多题批量（单引号 heredoc 零转义）：`zf ask --stdin << 'EOF' ... EOF` 或 `zf ask --from-file <path>`。
- **精炼回传结构**：
  ```json
  {
    "approval_id": "apr-20261226-009",
    "verdict": "answered",
    "answers": { "鉴权方式": "JWT 无状态 (推荐)" },
    "notes": { "鉴权方式": "Access Token 有效期 2 小时" }
  }
  ```
- **桌面端统一复用组件 `<AskQuestionPanel>`**（同时接入对话内嵌 `InlineApprovalDock` 与 `ApprovalCenterView`，彻底移除 `<Select>` 下拉框）：
  - **顶部进度 Chip 栏**（多题时）：`[1. 鉴权方式 ✓] [2. 限流维度] [提交]`，一键切换；
  - **卡片式选项**：数字键标 `[1]`~`[4]` + 粗体 `label` + 简短 `description`；存在 `preview` 时并排展示高亮预览对比；
  - **内置「其他（自定义输入）」末项**：点击就地展开输入框，并支持为任意选项附加简短备注；
  - **全键盘加速**：`1`~`4` 快选（单选自动推进下一题或聚焦提交）、`←`/`→` 或 `Tab` 切题、`Cmd/Ctrl+Enter` 提交。

### 1.2 封闭裁决模型（`ApprovalVerdict`）

| 审批类型 | 允许的裁决选项 | 附带数据 |
| --- | --- | --- |
| `Question` | `Answered` \| `Dismissed` | `answers`（按 `header` 索引）+ 可选 `notes` |
| `Permission` | `AllowOnce` \| `AllowForNode` \| `AllowForFlow` \| `Deny(reason)` | 权限作用域、拒绝原因 |
| `PlanGate` | `Approve` \| `ApprovePlan` \| `RequestChanges(summary)` \| `Deny(reason)` | 调整后子 DAG 或打回上游重拆 |
| `ArtifactReview` | `Approve` \| `RequestChanges` \| `Comment` | 总评语 + 行内/块级批注列表（`InlineComment[]`）+ 被审交付件 `version` 与 `blake3` |

---

## 2. 双通道保活热等待与超窗优雅挂起唤醒协议

为同时保障「高频短等待单回合无感续跑」与「跨小时/跨重启不丢上下文」（[ADR-006](../adr/ADR-006-长时审批挂起与会话恢复机制.md)、[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md)），`zeroflow-ui` MCP 与兜底 CLI 共享同一套 `ApprovalHub` 状态机：

```mermaid
sequenceDiagram
    participant AI as Agent (Runtime 子进程)
    participant UI_CH as zeroflow-ui MCP / 兜底 CLI
    participant Hub as Approval Hub & Engine
    participant UI as 桌面审批面板 & Notifier

    AI->>UI_CH: 调用 zf_ask / zf_review_request / zf_permission_request (或同源 CLI)
    UI_CH->>Hub: 创建 ApprovalRequest (Pending) + 仅暂停当前 (flow_id, node_key) 看门狗
    Hub->>UI: 推送 InlineApprovalDock 卡片 + 审批中心角标 + zeroflow:notifier 通知

    loop 热等待窗口内 (默认 120s, 可配置)
        UI_CH-->>AI: MCP 通道每 15s 发送 notifications/progress 保活心跳
    end

    alt 场景 A：人类在热等待窗口内提交裁决
        UI->>Hub: SubmitApprovalDecision
        Hub-->>UI_CH: 若为 ArtifactReview 先固化不可变人工审核交付件 (.zf-reviews/*.md)
        UI_CH-->>AI: 直接作为工具返回值继续当前回合（零重启，退出码 0）
    else 场景 B：超出热等待窗口（人类暂未响应）
        Hub->>Hub: 节点转入 WaitingForApproval / WaitingReview，持久化 resume_session_id
        Hub-->>UI_CH: 返回 status="suspended_waiting_human"（CLI 返回退出码 5）
        UI_CH-->>AI: 明确指示正常结束本回合等待自动唤醒（严禁走 error 出口）
        Note over Hub,UI: 经过数分钟、数小时甚至桌面重启后...
        UI->>Hub: 人类提交裁决
        Hub->>Hub: 累加 human_turns +（若为评审）固化审核交付件 + 恢复节点状态
        Hub->>AI: 自动用 resume_session_id 唤醒原会话，注入裁决与批注续跑
    end
```

### 稳定性保障
1. **作用域隔离看门狗**：仅暂停当前等待审批的 `(flow_id, node_key)` 看门狗计时，绝不串扰其他并行节点或工作流；
2. **MCP 取消安全**：等待期间若客户端发送 `notifications/cancelled`，`zf ui-mcp` 立即回收等待协程，而审批单仍保留在审批中心，人类后续裁决同样可唤醒原会话；
3. **会话生命周期令牌**：`ZF_RUN_TOKEN` 绑定活跃 `agent_run_id` 生命周期（支持会话内续期），根除长等待后令牌过期断连。

---

## 3. 人工审核交付件与版本防偷换机制

为支撑 `zf node finish` 的客观核验（工具只检查事实，不代做决定），每次人类对 `ArtifactReview` 提交裁决后，引擎**自动固化并登记一份不可变「人工审核交付件」**：

- **落盘路径**：`<node_dir>/.zf-reviews/<artifact_name>.review.v<artifact_ver>.r<round>.md`（宿主真相金库为权威源，单向只读镜像至 `.zeroflow/`，登记 BLAKE3 基线）；
- **强制元数据**：
  - `artifact_key`：被审交付件键名（如 `clarify.prd`）
  - `reviewed_version`：被审交付件版本号（如 `2`）
  - `reviewed_blake3`：被审交付件内容 BLAKE3 摘要
  - `round`：该版本的审核轮次（`r1`, `r2`, ...）
  - `verdict`：`approved` | `request_changes` | `commented`
  - `reviewer`：审核人标识
  - `reviewed_at`：ISO-8601 时间戳
  - `open_blockers_count`：未解决 Blocker 批注数
  - `threads[]`：本轮全部原文行内/块级批注线程快照
- **防偷换版本校验规则**：
  - 执行 `zf node finish` 时，若该节点声明了 `human_review.required: true` 或交付件标记 `review_required: true`（且所选出口非 `error` 类），引擎核查每个待审交付件是否存在**同时满足以下条件**的人工审核交付件：
    1. `reviewed_version == 最新已登记版本号`；
    2. `reviewed_blake3 == 最新版本实际 BLAKE3`；
    3. `verdict == "approved"`。
  - 若 Agent 在 `v1` 获批后又登记生成了 `v2`，则 `v1` 的审核交付件**自动判定为失效（`stale`）**，`zf node finish` 返回退出码 `3` 并打回要求针对 `v2` 重新发起 `zf_review_request`。

---

## 4. 增强型 Gerrit 风格产物评审台（`<GerritArtifactReviewer>`）

### 4.1 全站统一代码语法高亮引擎
- 桌面端引入 **`highlight.js`**，按需静态注册约 25 种高频工程语言（Rust、TypeScript/TSX、JavaScript/JSX、Python、Go、Java、C/C++、Shell/Bash、YAML、JSON、TOML、SQL、CSS、HTML/XML、Markdown、Diff 等），同步渲染、零 WASM 异步闪烁、零额外网络请求；
- 通过 CSS 变量定义明/暗双主题语义配色 Token（关键字、字符串、类型、函数、注释、数字、宏/属性）；
- 统一升级 `CodeBlock.tsx`、`MarkdownContent.tsx` 与评审台，保持**对话代码块、产物预览、产物评审台**高亮体验完全一致。

### 4.2 三态视图与原文位置直接批注

| 产物类型 | 视图模式切换 | 渲染与语法高亮能力 | 原文位置直接批注（Gerrit 体验） |
| --- | --- | --- | --- |
| **Markdown 文档** | **`渲染`（默认）\| `源码` \| `版本 Diff`** | 完整 GFM 渲染（标题、表格、任务列表、引用、Frontmatter 芯片 + **代码块真实语法高亮**） | 解析阶段为每个块级节点（标题/段落/列表项/代码块/表格行/引用）标注**精确源码行区间 `[lineStart, lineEnd]`**：<br>1. 悬停任意渲染块显示 `+` 批注按钮，或**划选渲染正文**浮现「添加批注」气泡（自动捕获 `quoted_snippet`）；<br>2. 点击后**直接在该渲染块正下方内联展开批注编辑器**（选级别 `Blocker` / `Suggestion` / `Info` + 输入意见 + `Cmd/Ctrl+Enter` 暂存草稿）；<br>3. 已有 `InlineCommentThread` 与草稿直接内嵌在该块下方，支持行内回复、`Resolve`/`Reopen`、编辑与删除草稿。 |
| **Code / Patch 产物** | **`高亮 Diff`（默认，Unified / Split）\| `高亮源码`** | 按 `diff --git` 文件路径自动推断语言，对**每一行代码独立做语法高亮**，同时保留新增/删除底色与旧/新双侧真实行号 | 1. 悬停行号 gutter 显示 `+` 按钮；支持**点击单行**或 **`Shift+点击` 连续多行区间（如 `L42–L48`）**；<br>2. **直接在该行正下方内联展开批注编辑器**（不再跳转页面底部）；<br>3. 已有批注线程与草稿全部内嵌渲染在对应锚定行下方。 |

### 4.3 跨视图统一锚点与线程模型（`InlineCommentThread`）

渲染态、源码态与 Diff 态的批注**共享同一组持久化坐标与线程模型**，切换视图仍精准内联锚定：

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
      "created_at": "2026-12-26T14:40:00+08:00",
      "body": "空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。"
    }
  ]
}
```

### 4.4 评审工具栏、快捷键与草稿攒批提交
- **顶部工具栏**：版本对比选择器（任意 `vA → vB`，预设 `上版对比` / `初版对比`）、视图模式切换、未解决批注计数与 **`N` / `P` 逐条跳转导航**、展开/折叠全部线程；
- **底部常驻结论条**：输入总评后点击 **`通过 (Approve)`** / **`打回修改 (Request Changes)`** / **`仅评论 (Comment)`**，一次性原子落库所有草稿批注并生成本轮「人工审核交付件」；
- **内联快捷入口**：`InlineApprovalDock` 收到 `artifact_review` 时提供一键展开增强型评审台（弹窗或直达审批中心）。

### 4.5 回传 AI 的结构化评审反馈示例

```markdown
## 人工产物评审结果：Request Changes
- **评审单号**：`apr-20261226-014`
- **审核交付件**：`02-implement/.zf-reviews/code-changes.review.v1.r1.md`
- **交付件**：`dev-tasks/auth-module/implement.code-changes`（评审版本：`v1`）
- **总评**：鉴权中间件存在空 Token 绕过风险，且缺少过期时间单测，请修复后重新登记 `v2`。

### 原文批注清单（共 2 条待解决）
1. **[BLOCKER | `thr_8821`] `crates/auth/src/middleware.rs:42-48`**
   - 引用原文：`if token.is_empty() { return Ok(next.run(req).await); }`
   - 批注：空 Token 直接放行属于高危鉴权绕过，这里必须返回 401 Unauthorized。
2. **[SUGGESTION | `thr_8822`] `crates/auth/tests/jwt_test.rs:15`**
   - 批注：请补充 `exp` 过期 1 秒后的拒绝测试用例。

> 修复完成后，请运行 `zf artifact register --name code-changes --from-git` 登记 `v2`，
> 然后针对 `v2` 重新调用 `zf_review_request`（或 `zf review request`）获取通过的审核交付件，
> 再执行 `zf node finish --output next --summary "..."` 提交完成检查。
```

### 4.6 跨版本线程核销（Resolution）
当 AI 登记 `v2` 并重新发起 `zf_review_request` 后，评审台在 `v1 → v2` 对比模式下自动将未解决线程重定位到新行号位置；人类确认修复后可点击 `Resolve` 并提交 `Approve`，生成针对 `v2` 的 `approved` 人工审核交付件。

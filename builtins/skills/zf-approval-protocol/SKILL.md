---
name: zf-approval-protocol
description: 当遇到需求歧义需要向人类提问、需要申请越权敏感操作许可、需要主动推送交付件评审或查询审批单状态时必须使用本技能。
---

# ZeroFlow 审批中心与结构化提问协议

## 核心铁律（Iron Laws）

1. **禁止在普通输出文本中停下来向用户提问**：节点 Agent 运行在受控非交互通道中，口头提问无法路由到审批中心。
2. **禁止调用 Runtime 原生 `AskUserQuestion` / `ask_user` 工具**：该类工具会被 ZeroFlow 安全钩子拦截。
3. **一切人类确认必须经由 `zf_ask` / `zf_permission_request` / `zf_review_submit`（优先使用 MCP 工具，亦可用对应 `zf` CLI）提交审批中心**。
4. **审批与评审均为阻塞式调用，严禁因等待审批而走 `error` 出口退出**：调用后工具会一直阻塞直至人类在对话页选择框或审批中心完成裁决并直接返回答案/批准结果，拿到结果后在当前会话继续完成任务即可。

---

## 1. 发起结构化提问（`zf ask` / `zf_ask`）

### 提问设计原则（借鉴 Superpowers Brainstorming 纪律）
- **先自己查代码，再问人类**：能从仓库代码、配置或上游交付件直接确认的事实，绝不打扰人类；
- **优先选择题并给出推荐项**：使用 `single_select` / `multi_select` / `confirm`，将最合理的推荐方案放第一位并设为 `default_value`，降低人类决策负担；
- **聚焦关键决策**：把同类相关的 1~4 个高价值决策收敛到一次清晰表单中，附上每个选项的取舍影响。

### 调用示例
```bash
zf ask --json '{
  "kind": "question",
  "title": "认证令牌存储方案确认",
  "prompt": "现有服务已支持 Cookie 与 Bearer Header，请确认本次新接口采用的方案：",
  "fields": [
    {
      "key": "auth_mode",
      "label": "鉴权方式",
      "field_type": "single_select",
      "required": true,
      "options": ["无状态 JWT (推荐)", "服务端 Session Cookie"],
      "default_value": "无状态 JWT (推荐)"
    },
    {
      "key": "extra_notes",
      "label": "补充约束（可选）",
      "field_type": "text",
      "required": false,
      "options": []
    }
  ]
}'
```

---

## 2. 申请敏感操作权限（`zf permission request` / `zf_permission_request`）

需要执行高风险或越界操作（如数据库迁移、外部网络部署、破坏性清理）时，先提交权限审批单：
```bash
zf permission request --json '{
  "kind": "permission",
  "title": "执行本地数据库 Schema 迁移",
  "action": "db.migrate",
  "resource": "migrations/004_billing.sql",
  "reason": "集成测试需要应用新增账单表结构"
}'
```

---

## 3. 提交评审与查询审批状态

- 显式推送交付件至 Gerrit 评审台：`zf_review_submit` / `zf review submit --target <node.artifact> [--version <n>] [--title "<标题>"]`（默认阻塞等待人类完成评审并返回裁决与行级批注）
- 查询单条审批单状态：`zf approval status --id <approval_id>` / `zf_approval_status`
- 列出当前工作流待处理审批：`zf approval list --pending-only` / `zf_approval_list`
- 若人类在评审中选择 `RequestChanges`，根据返回的行级批注修复交付件、重新登记新版本后再继续流程，切勿直接放弃节点。

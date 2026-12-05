---
name: zf-approval-protocol
description: ZeroFlow 审批中心结构化提问与权限请求协议
---

# 审批与提问协议

1. **禁止直接在回复文本中停下来向用户提问**：也禁止调用 Runtime 原生的 `AskUserQuestion` 工具。
2. **结构化提问**：调用 `zf ask --json '<Payload>'` 或对应 MCP 工具，清晰给出选项、默认值与影响说明，审批结果会出现在 ZeroFlow 审批面板并原路返回给你。
3. **权限申请**：需要执行超出沙箱边界的操作时，调用 `zf permission request --json '<Payload>'`。

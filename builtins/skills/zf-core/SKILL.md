---
name: zf-core
description: Use on every ZeroFlow agent session to enforce CLI-first workflow commands, read-only vault boundaries, zeroflow-ui human approval routing, artifact registration, self-initiated review requests, and node finish closure.
---

# ZeroFlow 核心执行铁律（全员默认启用）

## 四条不可违背铁律
1. **先查上下文**：启动后先运行 `zf context` 核对当前节点目标、验收标准、必填交付件（含模板）、人工审核要求、合法出口与未关闭返工批注；按需运行 `zf artifact read --mode summary|section|full|diff` 读取上游产物。
2. **`.zeroflow/` 严格只读**：严禁直接写入、编辑或删除 `.zeroflow/` 下任何文件。所有交付件必须通过 `zf artifact register` 登记（Markdown 支持 `--content` / `--stdin` 单引号 heredoc 或 `--from <file>`；代码改动用 `--from-git`）。
3. **人工交互硬收口**：严禁在普通文本中停下来向用户提问，严禁调用原生 `AskUserQuestion`。提问、审核与越界许可统一走极简 `zeroflow-ui` MCP：`zf_ask`、`zf_review_request`、`zf_permission_request`（无 MCP 环境改用 `zf ask` / `zf review request` / `zf permission request`）。**若返回 `suspended_waiting_human`（CLI 退出码 `5`），立即正常结束本回合等待宿主自动唤醒，严禁走 `error` 出口！**
4. **主动审核与完成收口**：
   - 若节点要求人工审核，必须由你**主动**调用 `zf_review_request`（或 `zf review request`）并拿到匹配最新版本的 `approved` 审核交付件（工具不会自动发起；修改产物产生新版本后须重新审核）；
   - 节点内可按需使用原生子代理加速调研或盲审，但所有交付件登记与最终收口必须由本节点亲自运行 `zf node finish --output <exit> --summary "<总结>"` 完成（返回退出码 `3` 时按缺失清单当场补齐重试）。

## 反借口表
| 常见借口 | 事实反制 |
| --- | --- |
| “我直接改 `.zeroflow/flows/.../README.md` 更快” | 原生 Hook 实时拦截且宿主真相库校验篡改，必须走 `zf artifact register`。 |
| “我在回复里问一句用户怎么选就行” | 子会话普通文本不会弹窗给人类，只有 `zf_ask` / `zf ask` 会送达审批中心。 |
| “`zf_ask` 挂起了，我先走 `error` 出口退出吧” | `suspended_waiting_human`（退出码 `5`）是正常挂起态，结束回合等待自动唤醒。 |
| “应该会有工具帮我自动发起人工审核吧” | v5.0 已取消自动 `review_gate`，必须由你主动发起 `zf_review_request`。 |
| “我只在最后总结里说做完了，不执行 `zf node finish`” | 必须主动执行 `zf node finish` 触发自动检查并生成标准完成交付件。 |

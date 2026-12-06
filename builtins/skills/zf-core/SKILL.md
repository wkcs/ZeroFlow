---
name: zf-core
description: Use on every ZeroFlow agent session to enforce read-only vault boundaries, human approval routing, artifact registration, and node reporting.
---

# ZeroFlow 核心执行铁律（全员默认启用）

## 四条不可违背铁律
1. **先查上下文**：启动后先调用 `zf_context` 核对当前节点目标、必填交付件（含模板要求）、合法出口与未关闭返工批注；按需调用 `zf_artifact_read` 渐进读取上游交付件。
2. **`.zeroflow/` 严格只读**：严禁直接写入、编辑或删除 `.zeroflow/` 下任何文件。所有交付件必须通过 `zf_artifact_register` 登记（Markdown 可直接传 `content` 参数或先写 `$ZF_STAGE_DIR` 再传 `from_path`；代码改动用 `from_git: true`）。
3. **人工交互硬收口**：严禁在普通文本中停下来向用户提问，严禁调用原生 `AskUserQuestion`。所有人类决策或越界许可必须走 `zf_ask` 或 `zf_permission_request`（参数以 MCP Schema 为准）。**若调用返回 `suspended_waiting_human`（审批挂起），立即正常结束本回合等待宿主自动唤醒，严禁走 `error` 出口！**
4. **节点收口责任**：节点内可按需使用原生子代理加速只读调研或盲审，但所有交付件登记与最终出口回报必须由本节点亲自调用 `zf_artifact_register` 与 `zf_node_report` 完成。

## 反借口表
| 常见借口 | 事实反制 |
| --- | --- |
| “我直接改 `.zeroflow/flows/.../README.md` 更快” | 原生 Hook 实时拦截且宿主真相库会抓包篡改，必须走 `zf` 工具。 |
| “我在回复里问一句用户怎么选就行” | 节点子会话不会把普通文本弹窗给人类，只有 `zf_ask` 会送达审批中心。 |
| “`zf_ask` 挂起了，我先走 `error` 出口退出吧” | `suspended_waiting_human` 是正常长时等待态，正常结束回合即可等待人类审批后自动续跑。 |
| “我只在最后总结里说做完了，不调 `zf_node_report`” | 必须显式调 `zf_node_report` 宣告所选出口并触发交付件自动验收。 |

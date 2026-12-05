---
name: zf-resume-recovery
description: ZeroFlow 新会话断点恢复与接管指南
---

# 断点恢复协议

当在新会话接管一个进行中或意外中断的工作流时：
1. 先读取 `.zeroflow/flows/<flow-id>/RESUME.md` 与 `README.md`；
2. 执行 `zf flow status` 确认最新事件游标和挂起审批单状态；
3. 对已处于 `completed` 状态的节点严禁重跑，优先恢复或解决活跃阻塞节点。

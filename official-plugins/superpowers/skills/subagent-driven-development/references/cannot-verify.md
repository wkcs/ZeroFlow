# “无法仅从 Diff 核验（Cannot Verify From Diff）”项的处理

属于 `superpowers:subagent-driven-development`。

任务审查者可能会报告“⚠️ Cannot verify from diff”项——即位于未改动代码中或跨越多任务的需求。这些条目不会阻止其余部分的审查，但你必须在将当前任务标为完成之前亲自逐一核实解决它们：你掌握着审查者所缺乏的完整计划与跨任务上下文。如果你确认某一项确实是真实缺口，将其视为未通过规范审查——连同其他发现一起送入修复循环。

# 从已有账本恢复执行

属于 `superpowers:subagent-driven-development`。当前计划的工作区在 `<workspace>/progress.md` 已经存在一份账本（在 ZeroFlow 下：位于 `$ZF_STAGE_DIR/sdd/<plan-basename>/progress.md`，同时宿主系统会在 `.zeroflow/flows/<flow_id>/LEDGER.md` 维护权威镜像账本）。

在 ZeroFlow 下，务必先运行 `zf resume` 检查 `completed_nodes_do_not_rerun`、近期裁决（rulings）、延后处理的 Minor 项（deferred minors）以及最新检查点，然后再轻信任何本地临时文件或压缩后的会话摘要。

如果账本第一行写明的正是你当前的计划文件，那么所有已标有 `Task <N>: complete` 行的任务均已完成（DONE）——切勿重新分派它们；从第一个没有该完成行的任务继续。如果某个任务的最后一行是一条修复轮（fix round）记录，说明它正处于修复循环中途：从下一轮继续该循环。如果账本第一行写的是另一个计划文件——或者发现旧扁平路径 `.superpowers/sdd/progress.md` 下遗留的杂散账本——那是其他计划的进度：把它原封不动留在原地，另起一份属于你自己的全新账本。

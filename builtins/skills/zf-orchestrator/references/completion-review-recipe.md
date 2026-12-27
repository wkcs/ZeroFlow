# 子节点完成审阅配方（`zf-orchestrator`）

在每次调用 `zf node accept` 或 `zf node rework` 之前，按顺序核对以下 5 项：

1. **退出状态硬门槛**：确认回报中的 `exit_status == "completed"`（或正常完成态）。若为 `failed`、`interrupted`、`blocked`、`stalled`、`incomplete_exit`，立刻终止放行并转入排查/恢复；收到 `blocked` 阻断通知时不要反复重试，先向人类汇报阻断原因。
2. **客观交付件核验**：检查 `.zf-completion.md` 与 `zf artifact verify --target <node>`：
   - 必填交付件全部已登记（无 `missing`）；
   - BLAKE3 完整性通过（无 `tampered_files`）；
   - 若声明了 `review_required`，确认存在匹配最新版本的 `approved` 审核交付件（无 `missing_reviews` / `stale_reviews`）；
   - 若为容器节点，确认所有内部子节点与 `<scope>/end` 均已完成。
3. **产出实质质量对齐**：结合原始需求、节点职责与上游上下文，用 `zf artifact read --mode summary` 检查交付件摘要是否真正回答了问题并达到应有的专业标准（警惕“文件存在但内容敷衍”）。
4. **遗留次要项与裁决同步**：若子节点回报中提到未处理的 Minor 发现或自主裁决，确保已记录至 `zf ledger add --kind deferred_minor|ruling`。
5. **路由决策**：
   - 全部通过 → 节点在 `zf node finish` 通过客观检查时已自动置为 `completed` 并激活下游路由，直接运行 `zf flow status` 派发已就绪的下游节点即可（若节点尚未完成，可调用幂等的 `zf node accept --target <node> --output <chosen_output>`）；
   - 缺件或审核失效（且未超返工预算） → 优先 `zf dispatch resume --target <node> --message "<缺件补齐指令或自定义唤醒提示词>"` 补齐；
   - 质量或规格不符 → `zf node rework --target <node> --reason "<附带具体 file:line 与验收缺口>"`（达到 `escalation_after` 时要求从零重新审视）。

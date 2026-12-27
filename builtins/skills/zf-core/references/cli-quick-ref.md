# ZeroFlow CLI 命令速查与退出码表（`zf-core`）

仅在需要确认精确参数或退出码语义时按需查阅本文件。

## 退出码契约（权威定义）

| 退出码 | 语义 | 你必须采取的动作 |
| --- | --- | --- |
| `0` | 成功完成 | 继续下一步；若为 `zf node finish` 则可结束回合 |
| `3` | 客观验收未通过（缺件 / 审核缺失或失效 / 模板校验失败 / 未核销批注） | **逐条按输出清单补齐**，重新执行验证后再 `zf node finish` |
| `5` | `suspended_waiting_human`（已安全挂起等待人类回答/审批） | **立即正常结束本回合等待自动唤醒**；严禁重试、严禁走 `error` |
| 其他非零 | 命令参数错误、权限拒绝或系统故障 | 读全 stderr；若为权限拒绝切勿绕过，改为走合规渠道或 `zf_ask` |

## 常用 CLI 速查

### 上下文与恢复
```bash
zf context                                    # 查看当前节点目标、验收标准、交付件、出口、批注
zf resume                                     # 跨会话/压缩恢复包（禁重跑清单、裁决、检查点、推荐下一步）
zf ledger add --kind <kind> --summary "..."   # kind: ruling|milestone|deferred_minor|blocker|lesson|handoff|context_pressure|escalation
zf ledger list [--kind <kind>] [--limit 20]   # 查看账本记录
zf checkpoint create --trigger <t> --summary "..." [--next-steps "..."]
zf checkpoint latest                          # 查看最新检查点
```

### 交付件与审核
```bash
zf artifact register --name <name> --from "$ZF_STAGE_DIR/<file>"
zf artifact register --name <name> --from-git
zf artifact register --name <name> --content "<inline text>"
zf artifact read --mode summary|section|full|diff --target <node.artifact>
zf artifact verify                            # 检查当前节点全部必填交付件与审核状态
zf review request --artifact <name>           # 发起人工审核（CLI 回退渠道）
zf ask "<问句>" -H "<短标题>" -o "推荐项（推荐）:说明" -o "备选项:说明"
zf node finish --output <exit_id> --summary "<总结>"
zf node block --reason "<阻断原因>"             # 任务被阻断时上报阻断状态与原因，无需再 finish
```

### 开发档案与 RSI（只读查询 / 提交与校验）
```bash
zf journal summary
zf journal spans [--errors-only] [--limit 50]
zf journal export [--out "$ZF_STAGE_DIR/journal"]
zf rsi analyze --include-spans
zf rsi propose --from-file "$ZF_STAGE_DIR/proposal.json"
zf rsi verify --id <proposal_id>
```
> 注意：`zf rsi approve|apply|rollback` 受 RBAC 保护，**仅人类可批准执行**。

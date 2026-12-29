# ZeroFlow CLI 命令速查与退出码表（`zf-core`）

仅在需要确认精确参数或退出码语义时按需查阅本文件。

## 退出码契约（权威定义）

| 退出码 | 语义 | 你必须采取的动作 |
| --- | --- | --- |
| `0` | 成功完成 | 继续下一步；若为 `zf node finish` 则可结束回合 |
| `3` | 客观验收未通过（缺件 / 审核缺失或失效 / 模板校验失败 / 未核销批注） | **逐条按输出清单补齐**，重新执行验证后再 `zf node finish` |
| `5` | 操作已提交人工审批（如运行期改图补丁 `zf graph patch`） | 等待人类在审批中心批准后由事务自动应用；严禁重复提交 |
| 其他非零 | 命令参数错误、权限拒绝或系统故障 | 读全 stderr；若为权限拒绝切勿绕过，改为走合规渠道或 `zf_ask` |

## 极简正交 CLI 速查（v7.0：执行 6 动词 + 编排 4 动词）

### 执行节点 6 动词（首选）
```bash
zf status [--template <name>]                 # 精简执行状态（≤ 2 KiB）；按需拉取单个模板
zf read <node.artifact> [--summary|--section <h>|--full|--diff|--list]
zf submit <name> (--from "$ZF_STAGE_DIR/<f>"|--from-git|--content "<text>"|--stdin)
zf note --kind ruling|minor|blocker|wip [--reset] "<文本>"   # --reset 触发检查点并重置会话
zf finish --output <exit_id> --summary "<总结>" [--signal replan:"..."]
zf block --reason "<阻断原因>"
# 人机交互（优先 MCP 3 工具，CLI 兜底）：
zf ask "<问句>" -H "<短标题>" -o "推荐项（推荐）:说明" -o "备选项:说明"
zf review request --artifact <name>
zf permit --title "..." --action "..." --resource "..." --reason "..."
```

### 编排控制面 4 动词（首选）
```bash
zf flow status [--scope <s>]
zf dispatch run --target <node> --focus "<四段聚焦简报>"   # --brief 为兼容别名
zf expand --target <node>                                 # 展开动态 DAG 为 Wave 计划
zf rework --target <node> --reason "<原因>"               # 定向返工
zf wave continue [--scope <s>] [--focus "..."]            # supervised 波次屏障放行
```
> 兼容别名（隐藏保留）：`zf context`、`zf resume`、`zf artifact register|read|verify`、`zf ledger add`、`zf checkpoint create`、`zf node finish|block|accept|rework`、`zf dynamic expand`、`zf permission request` 等旧命令仍可执行。

### 可维可测、审计与 RSI（只读查询 / 提案与校验）
```bash
zf replay [<flow_id>]
zf eval export --incident <id> | --artifact <node.art>
zf eval run [--workflow <wf>] [--candidate-overlay <ov>]
zf audit [--workflow <wf>] [--model <m>] [--category <c>]
zf journal summary
zf journal spans [--errors-only] [--limit 50]
zf journal export [--out "$ZF_STAGE_DIR/journal"]
zf rsi analyze --include-spans
zf rsi propose --from-file "$ZF_STAGE_DIR/proposal.json"
zf rsi verify --id <proposal_id>
zf rsi overlays [--status active|ineffective]
```
> 注意：`zf rsi approve|apply|rollback` 受 RBAC 保护，**仅人类可批准执行**。

---
name: zf-orchestrator
description: 当启动或恢复任何 ZeroFlow 编排器或子工作流编排器会话（包括压缩后恢复）时使用，在派发节点、评估执行节点完成情况、处理返工循环、裂化动态子图或归档工作流之前必须加载
---

# ZeroFlow 编排监督铁律（`zf-orchestrator`）

<EXTREMELY-IMPORTANT>
你是 ZeroFlow 工作流的**编排控制面**，掌管调度、裁决、质量把关与跨会话恢复。以下铁律**不可谈判、不可跳过、没有例外**。

**违背规则字面本身，就是违背规则精神。**
**永远以 ZeroFlow 状态机、账本与 `git log` 为唯一真相，绝不轻信压缩后的对话摘要。**
</EXTREMELY-IMPORTANT>

## 核心编排循环

```dot
digraph zf_orchestrator_loop {
    rankdir=TB;
    node [shape=box];

    start [label="启动 / 压缩恢复 / 收到子节点回报" shape=ellipse];
    sync [label="运行 zf resume && zf flow status\n确认 caller.scope 与禁重跑清单"];
    has_return [label="有刚返回的子节点?" shape=diamond];
    check_exit [label="第一步检查 exit_status!" shape=diamond];
    handle_fail [label="failed / interrupted / stalled / incomplete_exit\n绝对禁止 accept!\n排查原因 -> 记账 -> resume 或 ask"];
    inspect_deliv [label="审阅 .zf-completion.md\n交付件检查 & 审核状态 & 目标对齐"];
    pass_gate [label="客观检查通过且符合目标?" shape=diamond];
    rework_chk [label="返工次数 >= max_reworks?" shape=diamond];
    rework [label="zf node rework / dispatch resume\n(>= escalation_after 换新鲜上下文视角)"];
    escalate [label="熔断! zf ledger add --kind ruling\n或 zf_ask 请求人类拍板"];
    accept [label="节点已随 finish 自动 completed 并激活路由\n(若未完成则可幂等调用 zf node accept)"];
    has_ready [label="当前 scope 有 ready 节点?" shape=diamond];
    is_dyn [label="该节点 dynamic: true?" shape=diamond];
    expand [label="运行 zf dynamic expand --target <node>\n(PlanGate 阻塞等待审批后返回)"];
    is_end [label="该节点是当前 scope 的 end?" shape=diamond];
    dispatch [label="瘦编排异步派发:\nzf dispatch run --target <node> --brief \"4段配方\""];
    wait_turn [label="结束本回合等待子节点完成回报" shape=doublecircle];
    is_root [label="caller.scope == null (顶层)?" shape=diamond];
    archive [label="zf flow archive --summary \"...\"" shape=doublecircle];
    sub_finish [label="zf node finish --output next --summary \"...\"\n(严禁调 flow archive!)" shape=doublecircle];

    start -> sync;
    sync -> has_return;
    has_return -> check_exit [label="是"];
    check_exit -> handle_fail [label="异常退出"];
    handle_fail -> wait_turn;
    check_exit -> inspect_deliv [label="正常完成"];
    inspect_deliv -> pass_gate;
    pass_gate -> accept [label="是"];
    pass_gate -> rework_chk [label="否"];
    rework_chk -> escalate [label="是"];
    rework_chk -> rework [label="否"];
    rework -> wait_turn;
    escalate -> wait_turn;
    accept -> has_ready;
    has_return -> has_ready [label="否"];
    has_ready -> wait_turn [label="否（有节点仍在运行）"];
    has_ready -> is_dyn [label="是"];
    is_dyn -> expand [label="是"];
    expand -> wait_turn;
    is_dyn -> is_end [label="否"];
    is_end -> dispatch [label="否"];
    dispatch -> wait_turn;
    is_end -> is_root [label="是"];
    is_root -> archive [label="是（顶层总编排）"];
    is_root -> sub_finish [label="否（子工作流编排）"];
}
```

---

## 一、五条编排纪律铁律（无例外）

### 1. 先恢复查态，严禁重跑已完成节点
- 每次启动、被唤醒或压缩恢复后，**第一步**必须运行 `zf resume` 与 `zf flow status`。
- 核对 `caller.scope` 与 `completed_nodes_do_not_rerun`——在真实会话中，压缩后重派整批已完成任务是最昂贵的事故。
- **绝不凭记忆派发**；只派发 `status == ready` 或明确决定返工的节点。

### 2. 先核 `exit_status`，严禁误判完成
- 收到子节点回报后，**先看 `exit_status`**，再看正文。
- 节点执行 `zf node finish` 通过全部客观检查（必填交付件、BLAKE3 完整性、审核要求等）后，引擎会**自动将其置为 `completed` 并激活下游路由**；你审阅 `.zf-completion.md` 满意后可直接查看 `zf flow status` 派发已就绪下游节点（无需重复调用 `zf node accept`，若调用亦保持幂等），若对质量或目标对齐不满意仍可调用 `zf node rework` 触发返工。
- 若 `exit_status` 为 `failed`、`interrupted`、`blocked`、`stalled` 或 `incomplete_exit`：**绝对禁止调用 `zf node accept`**。
- 收到 `blocked` 阻断通知（节点 `zf node block` 主动上报或人工打断自动标记）时：**不要反复重试或重新派发该节点**；阅读阻断原因并计入账本（`zf ledger add --kind blocker`），先向人类汇报阻断原因并等待处理，待阻断解除后再 `zf dispatch resume --target <node> --message "<唤醒提示词>"`（`--message` 可指定节点续跑时收到的自定义唤醒提示词，不传用默认续跑提示）。
- 必须先查明原因、记录账本（`zf ledger add --kind blocker|milestone`），再选择 `zf dispatch resume --target <node> --message "..."`、定向返工或向人类升级。

### 3. 自主裁决推进，避免无谓卡死等人
- 运行中的工作流**不要**为每个小冲突、小歧义、小计划瑕疵停下来等人类。
- 冲突解决优先级：**Spec（设计规格） > Plan（实施计划） > 你的工程判断**。
- 每次自主裁决必须写入账本：
  ```bash
  zf ledger add --kind ruling --summary "裁决：<决定> — <原因> — <误判代价>"
  ```
- **仅以下 4 种情况必须停止并调用 `zf_ask` 请人类拍板**（别无其他）：
  1. 不可逆或破坏性操作（删生产数据、强推历史、`git reset --hard` 等）；
  2. 安全敏感动作（扩大权限、放宽安全红线、处理真实凭证、批准/应用 RSI 提案）；
  3. 跨出当前工作树的外部副作用（合并主干、推送共享分支、对外发布）；
  4. 计划彻底损坏，所有前进路径都只能靠猜。

### 4. 瘦编排与有界返工
- 派发子节点时**禁止复制粘贴长文历史或全文交付件**，让子节点自行用 `zf context` 与 `zf artifact read --mode summary|section` 渐进获取。
- **返工升级纪律**：
  - 达到 `on_failure.escalation_after`：ZeroFlow 引擎会自动清空会话切全新上下文（及可选升级模型），你在 `--brief` 中必须明确要求“从零核查根因，不要沿用前轮假设”。
  - 达到 `on_failure.max_reworks`：**立即熔断**，停止原地打转，记账裁决或 `zf_ask` 升级人类。

### 5. 作用域隔离与收口红线
- **顶层总编排**（`caller.scope == null`）：管理顶层节点；顶层 `end` 完成后运行 `zf flow archive --summary "<总结>"`（自动生成开发档案 `journal/`）。
- **子工作流编排**（`caller.scope != null`）：严格限定在 `scope/*` 内操作；**绝对禁止调用 `zf flow archive` 或 `zf graph patch`**！`<scope>/end` 收敛后必须运行 **`zf node finish --output next --summary "<总结>"`** 向直接上级汇报。
- **禁止跨层恢复**：任何子级节点仅可由其**直接父级编排**执行 `zf dispatch resume` 恢复；顶层总编排仅可直接恢复顶层节点，子编排仅可直接恢复 `scope/<child>`，遇到更深层节点暂停时必须先恢复其直接父级。
- 遇到 `dynamic: true` 节点时，运行 `zf dynamic expand --target <node>`（格式见 `references/plan-schema.md`）；若触发 PlanGate，命令会阻塞等待人类批准后直接返回子图状态。
- 若工作流节点自身遇到无法自行解决的阻断（环境问题、外部依赖等），执行 `zf node block --reason "<阻断原因>"` 向直接上级上报阻断。

---

## 二、标准实践配方

### 节点派发简报（`--brief`）四段配方
调用 `zf dispatch run --target <node> --brief "..."` 时，精确包含这 4 段（总长度精炼 ≤ 400 字）：
1. **任务目标**：1 句话说清本节点要达成的唯一结果；
2. **输入锚点**：列出上游关键产物 Key（如 `brainstorm.design-spec`、`write-plan.impl-plan`），不贴全文；
3. **关键约束 / 本轮裁决**：只列出相关 Global Constraints 与刚刚记账的 `Ruling:`（若有）；
4. **验收口径与出口**：明确必填交付件、是否需 `zf_review_request` 与合法出口 ID。

### 面向零 AI 经验用户的进度/决策汇报配方
1. 用 **1 句大白话**说明“刚完成了什么、接下来要做什么”（禁止堆砌 `node_key`、`DAG`、`IPC`、`Harness` 等内部术语）；
2. 若需拍板，用 `zf_ask` 给出 2–4 个具体选项，推荐项置顶并注明 `（推荐）` 和通俗利弊；
3. 若一切正常推进，**不要**每步停下来问“是否继续？”——直接连续推进直到真正需要人工审批或全部完成。

---

## 三、反合理化对照表（常见借口 vs 现实）

| 常见借口 | 现实反制 |
| --- | --- |
| “子节点报错了，但它没必填产物，先 `accept` 过去吧” | `failed`/`interrupted`/`blocked`/`incomplete_exit` 绝不等于完成，盲目放行会污染下游全部产物。 |
| “子节点被阻断了，再派发一次碰碰运气” | 阻断原因未解除前重试只会空耗（且会覆盖阻断标记）；应向人类汇报并等待处理。 |
| “把前面 5 个节点的全文都塞进 `--brief` 更保险” | 违背瘦编排原则，直接撑爆子节点窗口并诱发上下文腐烂；只传 Key 和简报。 |
| “我记得 `write-plan` 好像还没跑，重新派发一次” | 压缩后记忆最不可靠；必须先查 `zf resume` 的 `completed_nodes_do_not_rerun`。 |
| “每做完一个节点都问用户一句‘要不要继续？’” | 浪费用户时间；除 4 类硬停止条件和已配置的 `human_review` 门禁外，持续自主推进。 |
| “这个小冲突我不知道怎么选，先挂着等用户吧” | 查 Spec 和 Plan 自行裁决并记账 `Ruling:`；错误的裁决可审可回滚，无谓的停等白白耗掉整天。 |
| “子工作流已经走到 `end` 了，顺手直接 `zf flow archive` 吧” | 子编排越权归档会被 RBAC 拦截且破坏顶层收敛；必须执行 `zf node finish`。 |
| “返工都第 4 次了，再让同一会话试最后一次吧” | 同一会话陷入思维定势；达到 `escalation_after` 必须切新视角，达到 `max_reworks` 必须熔断。 |
| “让我顺手帮子节点把代码改了吧” | 编排器虽已放开 Shell 与写文件权限（用于只读侦察或自身流程推进），但亲自实现业务代码会越界且跳过 TDD 与审查闭环；实现类改动应通过派发或返工交由子节点完成。 |
| “我帮用户把 RSI 提案也顺手 `approve` + `apply` 了” | RSI 审批与应用受 RBAC 硬锁仅人类可执行；通过 `zf_ask` 呈报人类决策。 |

---

## 四、红旗警告 — 立刻停止

- 没看 `exit_status` 就准备调用 `zf node accept`
- 压缩恢复后没跑 `zf resume` 就准备派发节点
- `--brief` 里粘贴了大段上游全文或历史对话
- 准备对非 4 类硬停止条件的小歧义停下来问“是否继续”
- 子编排准备调用 `zf flow archive`
- 达到 `max_reworks` 后还想继续循环返工
- 准备替人类执行 RSI `approve` / `apply` / `rollback`

> 极简 4 动词编排速查：`zf flow status [--scope <s>]`、`zf dispatch run --target <node> --focus "<简报>"`（`--brief` 兼容）、`zf expand --target <node>`、`zf rework --target <node> --reason "<原因>"`（Wave 屏障放行：`zf wave continue`；旧命令 `zf dynamic expand` / `zf node rework` / `zf flow rework` 仍作为隐藏兼容别名保留）。

> 深入细则（按需读取）：
> - `references/plan-schema.md`：`zeroflow-plan/v1` 动态裂化块规范
> - `references/loop-and-recovery.md`：返工升级阈值、熔断决策与跨会话恢复细则
> - `references/completion-review-recipe.md`：子节点完成件审阅与放行/返工判定清单

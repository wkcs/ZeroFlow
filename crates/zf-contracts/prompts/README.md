# ZeroFlow 内置提示词模板（v7.0 `minijinja` 整页强类型模板）

本目录集中维护 ZeroFlow 编排控制面面向 Agent 的**全部内置提示词**，采用 **一类完整提示词 = 一个 `.md.j2` 文件** 的所见即所得结构，由 [`minijinja`](https://docs.rs/minijinja) 以 `UndefinedBehavior::Strict` 渲染，每个模板绑定一个 `#[derive(Serialize)]` 强类型 ViewModel（定义于 `crates/zf-contracts/src/prompts.rs`）。

面向人类的 UI / CLI 文案（如时间线标题、`/status` 输出、错误提示）**严禁**放入本目录。

## 模板清单（15 个通用、领域无关模板）

| 模板文件 | 对应 ViewModel | 引用 Crate | 用途 |
| --- | --- | --- | --- |
| [`system/node_contract.md.j2`](system/node_contract.md.j2) | `NodeContractVm` | `zf-orchestrator` | 执行节点 L2 静态契约与首轮 `session_reminders` |
| [`system/orchestrator_contract.md.j2`](system/orchestrator_contract.md.j2) | `OrchestratorContractVm` | `zf-orchestrator` | 编排节点 L2 静态契约、`extra_prompt` 与首轮 `session_reminders` |
| [`system/skills_nav.md.j2`](system/skills_nav.md.j2) | `SkillsNavVm` | `zf-orchestrator` | L3 技能渐进披露导航 |
| [`dispatch/task_turn.md.j2`](dispatch/task_turn.md.j2) | `TaskTurnVm` | `zf-orchestrator` | 执行节点 / 子工作流回合输入（含直连上游 `HandoffPacket`、`consumes` 切片、返工与 Playbook） |
| [`dispatch/orchestrator_wake.md.j2`](dispatch/orchestrator_wake.md.j2) | `OrchestratorWakeVm` | `zf-orchestrator` | 顶层编排每轮启动与唤醒提示词 |
| [`notify/node_event.md.j2`](notify/node_event.md.j2) | `NodeEventVm` | `zf-orchestrator` | 节点回报、阻断、未收口、失败、审批唤醒、消息脚注与返工上下文 |
| [`notify/finish_nudge.md.j2`](notify/finish_nudge.md.j2) | `FinishNudgeVm` | `zf-orchestrator` | 自动收口提醒 |
| [`recovery/session_resume.md.j2`](recovery/session_resume.md.j2) | `SessionResumeVm` | `zf-engine` / `zf-orchestrator` | `SessionStart` 动态恢复真相包与长会话 `resume_delta` |
| [`recovery/pre_compact.md.j2`](recovery/pre_compact.md.j2) | `PreCompactVm` | `zf-engine` | `PreCompact` 压缩前锚点保留提示 |
| [`handoff/cross_runtime.md.j2`](handoff/cross_runtime.md.j2) | `CrossRuntimeHandoffVm` | `zf-orchestrator` | 跨运行时会话切换交接壳 |
| [`cli/hook_advisories.md.j2`](cli/hook_advisories.md.j2) | `HookAdvisoryVm` | `zf-cli` | CLI 角色横幅与本地 Hook 告警 |
| [`bot/system_prompt.md.j2`](bot/system_prompt.md.j2) | `BotSystemPromptVm` | `zf-bot` | 助手基础系统提示词（身份、记忆、渠道绑定与控制面能力） |
| [`bot/room_context.md.j2`](bot/room_context.md.j2) | `BotRoomContextVm` | `zf-bot` | 助手群聊协作上下文（成员名单、对等协作规范、委托与接力） |
| [`bot/heartbeat.md.j2`](bot/heartbeat.md.j2) | `BotHeartbeatVm` | `zf-bot` | 助手周期自检（Heartbeat）提示词与未闭环行动项清单 |
| [`bot/event_trigger.md.j2`](bot/event_trigger.md.j2) | `BotEventTriggerVm` | `zf-bot` | 助手事件驱动触发器提示词与载荷封装 |

## 三级加载与版本追踪

按以下优先级加载模板（计算 `BLAKE3` 前 12 位作为 `template_version`）：

1. `$ZEROFLOW_HOME/evolution/prompts/<rel_path>`（RSI 演进覆写层）
2. `$ZEROFLOW_HOME/prompts/<rel_path>`（用户本地覆写层）
3. 编译期 `include_str!` 内置默认模板

若外部覆写文件存在语法或 Strict 缺变量错误，加载器会打印告警并自动降级回退内置模板。

## 校验命令

```bash
cargo test -p zf-contracts prompts
```

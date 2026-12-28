# ZeroFlow 内置提示词模板

本目录集中维护 ZeroFlow 编排控制面注入给 Agent 的**全部内置提示词**。修改本目录下的 Markdown 即可调整 Agent 行为，无需改动 Rust 代码（需重新编译生效）。

## 文件索引

| 文件 | 注入时机 | 引用代码 |
| --- | --- | --- |
| [`system.md`](system.md) | 每个 Agent 会话的**系统提示词**：L2 节点契约、L3 技能导航、L4 动态上下文、恢复态增量、工作流 `session_reminders` | `crates/zf-orchestrator/src/execenv/context_assembler.rs` |
| [`dispatch.md`](dispatch.md) | **用户提示词**：节点/子工作流派发、顶层编排每轮启动、续跑默认唤醒词、派发回执、跨运行时状态头 | `crates/zf-orchestrator/src/orchestrator.rs` |
| [`notify.md`](notify.md) | **Agent 间消息**：节点完成回报、阻断/未收口/异常通知、收口提醒、审批裁决唤醒、交付件自动验收段、返工上下文 | `crates/zf-orchestrator/src/orchestrator.rs`、`crates/zf-orchestrator/src/ipc_handler.rs` |
| [`session.md`](session.md) | **SessionStart / PreCompact Hook** 的 `additional_context`：角色铁律、`session_reminders` 恢复态重注入、节点锚点、跨会话恢复真相包 | `crates/zf-engine/src/ipc_handler.rs` |
| [`cli.md`](cli.md) | **CLI 角色横幅**与**本地 Hook 提示**（提示词注入扫描、上下文压力） | `crates/zf-cli/src/main.rs`、`crates/zf-cli/src/hook.rs` |

Agent 角色正文（L1 身份层）不在本目录：内置角色位于 `builtins/agents/*.md`，插件角色位于 `official-plugins/<plugin>/agents/*.md`。

## 分段语法

```markdown
<!-- @section: node_contract_identity -->
<!-- 变量：flow_id, node_key, node_title, node_kind, role_label -->
## 节点身份
- flow_id: `{{flow_id}}` | node_key: `{{node_key}}` ({{node_title}}) | kind: `{{node_kind}}` | 角色: `{{role_label}}`
<!-- @end -->
```

- `<!-- @section: 名称 -->` … `<!-- @end -->`：一条完整提示词。首尾空白自动裁剪。
- `<!-- 变量：a, b -->`：该分段使用的全部变量；无变量写 `<!-- 变量：无 -->`。单元测试会校验注释与 `{{}}` 占位符一致，**修改变量时必须同步更新此行**。
- `{{key}}`：占位符；未提供的变量渲染为空串。
- 条件分支（如「是否支持 MCP」「是否允许写文件」）由 Rust 代码决定拼装哪些分段，模板文件内**不包含**条件语法。
- 列表（交付件、出口、子节点）由 Rust 渲染为带换行的文本后，以单个变量传入（如 `{{artifacts_block}}`）。

## 修改指南

1. 先阅读对应分段的引用代码，确认变量的来源与上下游分段（很多提示词是分段拼装的）。
2. 修改文本时**保留硬约束语义**（如 `严禁误判完成`、`绝对禁止调用 zf node accept`），这些措辞被 e2e 测试断言保护。
3. 新增变量时同步更新 `<!-- 变量：… -->` 注释，并在调用方 `Vars::set` 传值。
4. 运行 `cargo test -p zf-contracts prompts` 校验模板结构，再运行引用该分段的 crate 测试。
5. 预算提示：L3 技能导航上限 8 KiB、L4 动态上下文上限 1500 B（常量位于 `context_assembler.rs`），超长会被截断。

## 与内置技能/角色的关系

系统提示词（L2–L4）负责**节点契约**（我是谁、要交付什么、怎么收口）；派发提示词负责**本回合任务**（brief 与上下文）；`builtins/skills/zf-core` 与 `builtins/skills/zf-orchestrator` 负责**流程纪律**（先查真值、证据先行、瘦编排）。三者措辞应保持一致，修改任一处时请同步核对另两处。

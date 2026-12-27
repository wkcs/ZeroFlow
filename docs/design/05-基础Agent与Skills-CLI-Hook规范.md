# 05 核心内置 Agent、Skills、CLI、极简 UI MCP 与 Hook 规范

> **v5.0 设计原则（[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)、[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md) 方案 A）**：
> 1. **CLI 优先 + 极简 3 工具 UI MCP**：ZeroFlow Core **彻底移除旧版 14 工具内置 `zeroflow-core` MCP（`zf mcp`）**。工作流编排设计、运行调度、上下文查询、交付件管理与节点收口 **100% 通过 `zf` CLI 完成**；仅针对强 UI 人机阻塞交互保留极简 3 工具 **`zeroflow-ui` MCP（`zf ui-mcp`：`zf_ask` / `zf_review_request` / `zf_permission_request`）**，并保留第三方外部 MCP（GitHub、数据库、浏览器等）的挂载能力。
> 2. **极简内置核心，领域能力全量插件化**：内置 3 个基础 Agent、3 个核心 Skill 与 4 个原生实时 Hook；核心 CLI 能力、核心 Skill 与强制 Hook 对**所有 Agent（含自定义 Agent）自动默认启用**。
> 3. **目标导向与契约末尾追加**：执行任何节点时，ZeroFlow 自动保留选定 Agent 的原始系统提示词，并在末尾统一追加 `<zeroflow_node_contract>` 节点要求。

---

## 1. ZeroFlow 内置核心 vs 工作流插件边界总览

| 维度 | ZeroFlow Core 唯一内置（全员自动生效） | 工作流插件包（`.zfw`）/ 用户扩展提供 |
| --- | --- | --- |
| **CLI（主干）** | **`zf` 全链路 CLI**：<br>- 编排设计期：`zf wf init / inspect / assets / node / edge / lint / dry-run`<br>- 运行执行期：`zf context` / `artifact` / `node check\|finish\|accept\|rework` / `flow` / `dispatch` / `dynamic` / `graph` / `review status`<br>- UI 交互同源兜底：`zf ask` / `zf review request` / `zf permission request` | 自定义工具 CLI（经 `cli` 列表与工作区环境注入） |
| **MCP** | **`zeroflow-ui`（`zf ui-mcp`）**：仅 3 个全员通用强 UI 阻塞交互工具（`zf_ask`、`zf_review_request`、`zf_permission_request`），无角色差异、无需裁剪（支持 MCP 的 Runtime 默认注入；Cursor CLI 回退同源 CLI） | 第三方外部 MCP Server（如 GitHub、Jira、数据库、浏览器等，经 `resolved_mcps` 正常托管） |
| **Hook** | **`zf hook` 原生实时钩子（4 事件）**：<br>- `pre-tool`（禁原生 Ask + 精准保护 `.zeroflow/` + **`allow_shell=false` 时的 `zf-only` 词法白名单** + 可选禁原生子代理 + 转发 ZPF Hook）<br>- `session-start`（启动/恢复/压缩后轻量激活核心协议与节点状态）<br>- `stop`（退出前检查是否已通过 `zf node finish`，活跃审批挂起时放行）<br>- `post-tool`（旁路错误审计） | 插件或 Agent 自定义的 `custom_hooks`（如 Lint、安全扫描、格式校验） |
| **Skill** | `zf-core`（≤350 词，**所有 Agent 默认启用**）<br>`zf-orchestrator`（≤450 词，**所有编排角色默认启用**）<br>`zf-workflow-studio`（编排工坊设计期专用，含 `references/dsl-spec.md` 与 `references/goal-to-workflow-patterns.md`） | 领域工程方法论 Skill（如官方研发插件包提供的 `sp-brainstorming`、`sp-test-driven-development`、`sp-code-review`、`sp-systematic-debugging` 等） |
| **Agent** | `zf.core/orchestrator`（统一编排 Agent，`allow_shell: false` 走 `zf-only` + `allow_file_write: false`）<br>`zf.core/worker`（极简通用兜底执行 Agent）<br>`zf.core/studio-copilot`（编排工坊内置工作流设计助手） | 所有领域角色 Agent（如 `analyst`、`architect`、`planner`、`developer`、`reviewer`、`tester`、运维/数据/文档专家等） |
| **Templates / Workflows** | **无**（Core 不内置任何行业文档模板或行业工作流） | 官方预置插件包（`official-feature-delivery.zfw`、`official-hotfix-triage.zfw`）与社区/团队工作流包 |

---

## 2. `agent.md` 规范、3 个内置 Agent 与自定义 Agent 追加协议

### 2.1 `agent.md` 文件格式（标准 YAML Frontmatter）

每个 Agent（无论核心内置、插件提供还是用户自定义）均以标准 Markdown 定义，顶部必须是**规范 YAML Frontmatter**，正文为精简的系统提示词：

```markdown
---
schema: zeroflow-agent/v1
id: developer
name: 工程实现 Agent
description: 遵循 TDD 实现子任务并登记代码 PatchSet 交付件
role_kind: executor                      # orchestrator | executor
# default_runtime / default_model 默认省略，继承 Workspace / Runtime 真实配置
skills:
  - sp-test-driven-development
  - sp-verification-before-completion
tools_policy:
  allow_shell: true                      # 设为 false 时自动启用 zf-only 细粒度放行（仍可调用 zf CLI）
  allow_file_write: true
  worktree_isolation: isolated           # inherit | isolated | none
---
你是本工作流中的工程实现 Agent...
```

> 无需在 Frontmatter 中手写 `zeroflow-ui`、`zf-core`、`zf-orchestrator` 或内核强制 Hooks——这些由 ZeroFlow Core 在执行装配期自动注入且不可移除。

### 2.2 Agent 解析顺序与 ID 规范化
- 查找 Agent 时统一调用 `normalize_agent_id` 兼容路径引用（`agents/developer.md`）、命名空间引用（`zf.core/orchestrator`）与纯 ID（`developer`）；
- 解析优先级：**Flow 实例插件包 `package_root` 显式路径 > SQLite 用户针对该 ID 的覆写配置 > `$ZF_HOME/agents/` > ZeroFlow Core 内置**。

### 2.3 ZeroFlow Core 内置的 3 个基础 Agent

| ID | 角色名称 | `role_kind` | 工具策略 | 核心职责与设计说明 |
| --- | --- | --- | --- | --- |
| `zf.core/orchestrator` | **统一编排 Agent** | `orchestrator` | `allow_shell: false`（`zf-only`）<br>`allow_file_write: false` | 通过 `zf flow status` 返回的 `caller.scope` 自动确定权限边界：<br>- `scope == null`（顶层总编排）：管理顶层节点、作为人类主对话入口，审阅子节点 `.zf-completion.md` 后自主决策 `zf node accept` 或 `zf node rework`，终结 `end` 后调用 `zf flow archive` 归档；<br>- `scope == "<wf_key>"`（子工作流编排）：严格隔离在 `<scope>/*` 内，对 `dynamic: true` 执行 `zf dynamic expand`，内部收敛后通过 **`zf node finish`** 触发递归检查并向直接上级提交标准完成交付件。 |
| `zf.core/worker` | **通用执行 Agent** | `executor` | `allow_shell: true`<br>`allow_file_write: true` | 未指定领域 Agent 时的开箱兜底角色：运行 `zf context` 理解目标与交付件要求 → 完成任务 → `zf artifact register` 登记 →（如需审核）主动调用 `zf_review_request` → 调用 `zf node finish` 触发完成检查并产出标准完成交付件。 |
| `zf.core/studio-copilot` | **编排工坊助手** | `orchestrator` | `allow_shell: false`（`zf-only`）<br>`allow_file_write: true` | 运行在 ZeroFlow 内置编排工作区，持有 `zf-workflow-studio` 技能，使用 `zf wf *` CLI（`init`/`inspect`/`assets`/`node`/`edge`/`lint`/`dry-run`）协助用户将日常工作快速落地为可校验的 `zeroflow/v1` 工作流。 |

### 2.4 自定义 Agent 系统提示词自动追加协议（`<zeroflow_node_contract>`）

用户在节点上选择任意自定义 Agent、插件 Agent 或内置 Agent 时，`execenv` 必须按**三段式严格顺序**装配 `system_prompt`，绝不覆盖用户原提示词：

1. **第一段（原样前置）**：选定 Agent 的原始 `system_prompt`（完整保留其专业角色定义、风格与领域规则）；
2. **第二段（领域增强）**：显式绑定的 L1 Skills 正文与 `<available_skills>` 渐进披露索引；
3. **第三段（末尾强制追加 `<zeroflow_node_contract>`）**：由 ZeroFlow 运行期自动生成并追加到系统提示词最后，确保最高指令遵循度：

```markdown
<zeroflow_node_contract>
## 节点身份
- flow_id: `<flow_id>` | node_key: `<node_key>` | kind: `task | workflow` | 角色: `executor | sub_orchestrator | root_orchestrator`

## 节点目标与验收标准
- goal: <NodeSpec.goal>
- acceptance_criteria:
  - <逐条列出>
- prompt_brief: <NodeSpec.prompt_brief>

## 声明交付件清单与登记方式
- `<name>` (`markdown|code|binary`, required/optional, review_required): <description>
  - 目标路径：`<path>` | 模板：`<template_path_or_none>`
  - 登记命令：`zf artifact register --name <name> (--from <file> | --stdin | --from-git)`

## 人工审核要求（如有）
- 需人工审核交付件：`<artifact_names>`
- 必须由你主动调用 `zf_review_request`（或 `zf review request`）发起审核并获得 `approved` 审核交付件，工具不会自动发起。

## 合法出口
- `<output.id>` (`<output.kind>`): <output.label>

## 上游可召回交付件 / 未关闭返工批注
- <动态注入清单与 `zf artifact read` 提示>

## 核心执行铁律与收口命令
- 详见自动加载的 `zf-core`（及编排角色 `zf-orchestrator`）技能。
- 完成后必须主动执行 `zf node finish --output <id> --summary "<总结>"`；检查未通过将返回退出码 `3` 并打回补齐。
</zeroflow_node_contract>
```

---

## 3. Skills 架构规范（借鉴 `obra/superpowers` 渐进披露）

### 3.1 四项核心设计准则
1. **L0 / L1 双层渐进披露**：
   - **L0 必载核心层**：`zf-core`（≤350 词，全员默认启用）与 `zf-orchestrator`（≤450 词，编排角色默认启用），经 `zf hook session-start` 在 `startup|resume|compact` 时保活；
   - **L1 挂载技能层**：节点直绑的 1~2 个核心方法论 Skill 正文 ≤500 词（参考手册外置 `references/`）；扩展技能池仅注入 `<available_skills>` 触发索引清单（`id` + `description` + 路径），按需读取。
2. **CSO 触发描述规范**：每个 `SKILL.md` Frontmatter `description` 必须以 `Use when ...` / `当……时必须使用` 开头，只写触发条件与症状，不剧透执行步骤。
3. **单一真相源**：协议纪律只写在 Core Skill 一次，避免在多个文件复制粘贴冗长参数手册；CLI 详细参数以 `zf <cmd> --help` 为准，3 个 UI MCP 工具以 `inputSchema` 为准。
4. **插件技能路径解耦**：领域 Skill 禁止硬编码 `builtins/templates/...` 或特定节点名，一律引导从 `zf context` 动态获取当前节点目标、交付件、模板与合法出口。

### 3.2 内置 3 个核心 Skill 规范

| Skill ID | 启用范围 | 预算 | 核心内容（纯 `zf` CLI + 极简 3 工具 `zeroflow-ui` MCP） |
| --- | --- | --- | --- |
| **`zf-core`** | **所有 Agent 默认自动启用** | ≤350 词 | 4 条铁律 + 反借口表：<br>1. 启动先执行 `zf context` 核对节点目标、验收标准、交付件清单、审核要求与合法出口；<br>2. `.zeroflow/` 严格只读，所有交付件必须经 `zf artifact register` 登记；<br>3. 严禁文本提问或调用原生 Ask，人类提问/审核/权限统一走 `zf_ask` / `zf_review_request` / `zf_permission_request`（Cursor 等无 MCP 环境改用 `zf ask` / `zf review request` / `zf permission request`）；**遇到 `suspended_waiting_human`（CLI 退出码 `5`）立刻正常结束本回合等待自动唤醒，严禁走 `error` 出口**；<br>4. 涉及人工审核必须主动发起并取得匹配最新版本的 `approved` 审核交付件；任务完成后必须主动调用 **`zf node finish`** 触发客观检查与标准完成交付件生成，退出码 `3` 时当场补齐重试。 |
| **`zf-orchestrator`** | **所有 `orchestrator` 角色默认自动启用** | ≤450 词 | 编排监督铁律 + 反借口表（`zeroflow-plan/v1` 外置 `references/plan-schema.md`）：<br>1. 启动先运行 `zf flow status` 确认 `caller.scope` 与 `ready_nodes`，通过 `zf dispatch run --target <n>` 异步派发；<br>2. 收到子节点唤醒后**先核对退出与完成状态**：`failed` / `interrupted` / `incomplete_exit` **绝对禁止调用 `zf node accept`**；<br>3. 仅当子节点通过 `zf node finish` 并提交标准完成交付件（`.zf-completion.md`）后，审阅其总结、交付件清单、人工审核记录、工具检查结果与所选出口，自主决定调用 `zf node accept` 推进路由、`zf node rework` 定向返工或 `zf dispatch resume` 续跑；<br>4. 严禁越权操作 `scope` 外节点：子工作流收敛后运行 **`zf node finish`** 触发递归检查并向直接上级回报；仅顶层总编排在顶层 `end` 完成后调用 `zf flow archive`。 |
| **`zf-workflow-studio`** | 编排设计期专用（`zf.core/studio-copilot`） | ≤450 词 | 附 `references/dsl-spec.md` 与 **`references/goal-to-workflow-patterns.md`**：指导 AI 按「明确总目标 → 拆分里程碑节点与交付件契约 → 设计人工审核点与异常返工出口 → 用 `zf wf assets` 复用真实资产 → 用 `zf wf node/edge` 原子改图 → 用 `zf wf lint` 与 `zf wf dry-run` 五维校验与预演」将日常工作工程化。 |

---

## 4. `zf` CLI 双域规范与极简 3 工具 `zeroflow-ui` MCP

### 4.1 统一输出、退出码与角色感知帮助
- **输出格式**：全局 `--format json|text`；检测到 `ZF_RUN_TOKEN` 或非 TTY 时**默认紧凑 JSON**，人机终端默认可读文本。
- **确定性退出码**：
  - `0`：成功
  - `1`：系统/IPC 故障或内部错误
  - `2`：参数/语法错误
  - `3`：检查未通过 / 被打回（`zf node finish` 缺件或审核失效、`zf wf lint` 报错）
  - `4`：RBAC 权限或作用域越权拒绝
  - `5`：长时审批挂起（`suspended_waiting_human`）
- **角色感知帮助**：`zf help` 检测到 `ZF_RUN_TOKEN` 时，优先展示当前角色可调用的子命令清单。

### 4.2 域 A：工作流编排设计期 CLI（`zf wf *`，离线/工坊可用）

| 命令 | 关键参数 | 说明 |
| --- | --- | --- |
| `zf wf init <file>` | `--id <id> --name <name> --goal <goal> [--pattern linear\|parallel\|review-loop]` | 生成目标导向 `zeroflow/v1` 工作流骨架 |
| `zf wf inspect <file>` | `[--format json\|tree\|mermaid]` | 查看拓扑、节点目标、交付件、审核点与出口 |
| `zf wf assets` | `[--workspace <dir>] [--kind agent\|skill\|runtime\|template\|mcp]` | 列出真实可用资产，杜绝编造 ID |
| `zf wf node add <file>` | `--id <id> --name <name> --goal <goal> [--kind task\|workflow] [--agent <id>] [--after <n>] [--before <n>] [--deliverable <name:type:path[:req][:review]>] [--output <id:label:kind>] [--dynamic] [--worktree isolated]` | 原子新增节点并自动维护拓扑边与 `order` |
| `zf wf node update <file>` | `--id <id> [--goal ...] [--agent ...] [--add-deliverable ...] [--require-review <art>] [--prompt-brief ...]` | 增量更新单节点配置 |
| `zf wf node remove <file>` | `--id <id> [--rewire]` | 删除节点并可选自动桥接上下游连线 |
| `zf wf edge add\|remove <file>` | `--from <src>[:<output>] --to <dst> [--label <lbl>]` | 维护出口连线并即时环检测 |
| `zf wf lint <path>` | 兼容 `zf validate`，支持 `.zf.yaml` 或 `.zfw` 目录 | 五维检查：Schema/DAG 无环、目标完备性、交付件/模板/审核闭环、出口连通性、资产引用真实性 |
| `zf wf dry-run <file>` | `[--inputs <json>]` | 静态模拟执行阶段、并发组、交付件传递与人工审核卡点 |

### 4.3 域 B：工作流运行执行期 CLI（需 `ZF_SOCKET` + `ZF_RUN_TOKEN`）

> 角色简写：`Exec` = 执行节点（`executor`）；`Sub` = 子工作流编排（`orchestrator` with `scope`）；`Root` = 顶层总编排（`orchestrator` root）。

| # | CLI 命令 | 核心语义与关键参数 | `Exec` | `Sub` | `Root` |
| --- | --- | --- | --- | --- | --- |
| 1 | `zf context` | `[--target <node>]` 获取节点目标、验收标准、交付件清单（含模板）、审核要求、合法出口、上游产物与返工批注 | 仅自身 | 仅 `<scope>` | 全部 |
| 2 | `zf artifact register` | `--name <n> (--from <file> \| --stdin \| --content <txt> \| --from-git) [--target-node <node>]` 登记交付件至真相库并单向镜像 | 仅自身 | 仅 `<scope>/*` | 全部 |
| 3 | `zf artifact read` | `--mode list\|summary\|section\|full\|diff [--target <node.art>] [--section ...] [--offset/--limit] [--from-version/--to-version]` 渐进只读查询 | 允许 | 允许 | 允许 |
| 4 | `zf review status` | `[--artifact <name>] [--target <node>]` 查询人工审核交付件及版本绑定有效性（`approved`/`stale`/`pending`/`missing`） | 仅自身 | 仅 `<scope>/*` | 全部 |
| 5 | `zf node check` | `[--target <node>]` 只读预检查交付件、子工作流与审核件完备性（不生成完成件、不通知上级） | 仅自身 | 仅 `<scope>` | 全部 |
| 6 | **`zf node finish`** | `--output <exit> (--summary <txt> \| --summary-file <p> \| --summary-stdin)` 主动触发检查；失败返回退出码 `3` 打回，通过则生成 `.zf-completion.md/.json` 并通知上级编排 | 仅自身 | 仅自身 `<scope>` | 拒绝 |
| 6b | **`zf node block`** | `--reason <txt> [--metadata-json <json>]` 上报当前任务被阻断（环境问题、外部依赖或无法继续执行）；节点置为 `blocked` 并写入 `node_blocks`，向直接上级发送 `node_blocked` 通知（含阻断原因、严禁 accept 与反复重试）；人工打断由工具自动标记 `source=human` 阻断 | 仅自身 | 仅自身 `<scope>` | 拒绝 |
| 7 | `zf flow status` | `[--scope <wf>] [--events <n>]` 查询拓扑、`ready_nodes`、会话 `exit_status`、完成交付件摘要与待办审批 | 拒绝 | 仅 `<scope>/*` | 全部 |
| 8 | `zf flow note` | `--append <txt>` 向 `README.md` 编排决策备注区追加记录 | 拒绝 | 允许 | 允许 |
| 9 | `zf dispatch run\|resume\|cancel` | `--target <node> [--brief / --message / --session]` 异步派发、唤醒续跑或中止节点 | 拒绝 | 仅 `<scope>/*` | 全部 |
| 10 | **`zf node accept`** | `--target <node> --output <exit> [--summary <txt>]`（保留 `zf node complete` 别名）编排审阅完成交付件后决定放行并路由（**不再自动拉起 `review_gate`**） | 拒绝 | 仅 `<scope>/*` | 全部 |
| 11 | `zf node rework` | `--target <node> --reason <txt>` 触发定向返工 | 拒绝 | 仅 `<scope>/*` | 全部 |
| 12 | `zf dynamic expand` | `--target <node> [--from-file <p> \| --stdin]` 展开 `dynamic: true` 节点 | 拒绝 | 仅 `<scope>` 内 | 全部 |
| 13 | `zf flow archive` | `[--summary <txt>] [--out <path>]` 顶层 `end` 完成后打包归档工作流 | 拒绝 | 拒绝 | 允许 |
| 14 | `zf graph patch` | `[--from-file <p> \| --stdin]` 运行期受控热改图（需 `security_floor.allow_orchestrator_patch == true`） | 拒绝 | 拒绝 | 按开关 |
| 15 | `zf ask` / `zf review request` / `zf permission request` | 与 `zeroflow-ui` MCP 1:1 同源的 CLI 入口（供不支持 MCP 的 Cursor CLI 兜底与终端调试；超窗返回退出码 `5`） | 允许 | 允许 | 允许 |

> 同时保留离线运维命令：`zf doctor`（探测本机 Runtime CLI、版本与真实能力分级）与 `zf market keygen | pack | publish | search | install | verify`（`.zfw` 签名市场工具）。

### 4.4 极简 3 工具 `zeroflow-ui` MCP（`zf ui-mcp`）

`zf ui-mcp` 是 ~200 行的薄 stdio JSON-RPC 2.0 转发层（支持协议版本 `2024-11-05` / `2025-03-26` / `2025-06-18` 协商、每 15s 发送 `notifications/progress` 保活心跳、响应 `notifications/cancelled` 回收任务），**无角色差异、无需动态裁剪**，仅暴露以下 3 个工具：

| MCP 工具名 | 1:1 同源 CLI | 核心用途与关键参数 |
| --- | --- | --- |
| **`zf_ask`** | `zf ask` | 类 Claude Code `AskUserQuestion` 结构化提问（无需传 `kind`、`title`、`prompt`） |
| **`zf_review_request`** | `zf review request` | 节点 Agent 主动发起交付件人工审核，阻塞/保活等待 Gerrit 评审裁决与原文批注，裁决后固化不可变审核交付件 |
| **`zf_permission_request`** | `zf permission request` | 高风险/越界操作权限申请（`action`, `resource`, `reason`, `title?`） |

#### `zf_ask` 严格 JSON Schema（类 Claude Code 极简设计）

```json
{
  "type": "object",
  "required": ["questions"],
  "properties": {
    "questions": {
      "type": "array",
      "minItems": 1,
      "maxItems": 4,
      "items": {
        "type": "object",
        "required": ["header", "question", "options"],
        "properties": {
          "header": { "type": "string", "maxLength": 12, "description": "短标签芯片（≤12 字，如：鉴权方式）" },
          "question": { "type": "string", "description": "完整清晰的问题（以问号结尾）" },
          "multi_select": { "type": "boolean", "default": false, "description": "是否允许多选" },
          "options": {
            "type": "array",
            "minItems": 2,
            "maxItems": 4,
            "items": {
              "type": "object",
              "required": ["label", "description"],
              "properties": {
                "label": { "type": "string", "description": "简短选项标题（推荐项放首位并标“(推荐)”）" },
                "description": { "type": "string", "description": "一句话说明取舍与影响" },
                "preview": { "type": "string", "description": "可选：代码/结构/配置预览片段" }
              }
            }
          }
        }
      }
    }
  }
}
```

#### `zf_review_request` 与 `zf_permission_request` Schema 要点
- `zf_review_request`：`{ artifact: string, version?: number, title?: string, message?: string, no_wait?: boolean }`（默认热等待并在 15s 间隔发 progress 心跳；若 `no_wait=true` 则立即返回 `approval_id`）；
- `zf_permission_request`：`{ action: string, resource: string, reason: string, title?: string }`。

---

## 5. 原生实时 Hooks 流水线规范（4 事件）

所有强制 Hook 通过单文件原生二进制 **`zf hook <event>`** 接入 Runtime 原生钩子，零 Bash/Python/Node 依赖，启动延迟 <5ms：

| Hook 命令 | 挂载事件 | 实时行为 | 关键可靠性与防误杀设计 |
| --- | --- | --- | --- |
| **`zf hook pre-tool`** | `PreToolUse` (`*`) | 1. 硬拦截原生交互提问工具（`AskUserQuestion`、`ask_user`、`question` 等），引导走 `zf_ask` / `zf ask`；<br>2. 若 `security_floor.disallow_native_subagent == true`，拦截原生子代理工具；<br>3. 精准拦截对 `.zeroflow/` 的直接写入/删除/重命名，引导走 `zf artifact register`；<br>4. **`allow_shell == false` 时启用 `zf-only` 词法白名单**：仅放行唯一可执行程序为 `zf`（或 `$ZF_BIN`）及带单引号定界符安全 heredoc（`<< 'EOF'`），严禁 `; \| \|\| & ` $() > >>` 链式或重定向绕过；<br>5. 若挂载第三方 ZPF `zeroflow:hook` 扩展插件，通过本地 IPC 同步转发裁决。 | 文件写/编辑工具**仅检查路径字段**，绝不扫描 `content`/`new_string` 正文；`ZF_ALLOW_SHELL` 经宿主 IPC 复核节点真实 `ToolsPolicy`，防子进程伪造环境变量。 |
| **`zf hook session-start`** | `SessionStart` (`startup\|resume\|compact`) | 在会话启动、恢复或上下文压缩后，从宿主 IPC 动态读取当前节点目标、缺失交付件、待通过人工审核交付件及未关闭 Gerrit 批注，注入 ≤200 词轻量状态提醒、`zf-core` 铁律与关键 `zf` 命令速查。 | 根除长会话压缩后遗忘 ZeroFlow 收口协议与人工审核要求的问题。 |
| **`zf hook pre-compact`** | `PreCompact` (`*`) | 在上下文压缩前从宿主 IPC 读取锚点状态并注入压缩保留提示（当前节点目标、已完成节点、已登记交付件 Key、未关闭评审批注），压缩完成后引导执行 `zf resume`。 | IPC 不可达时回退本地轻量锚点提示。 |
| **`zf hook post-tool`** | `PostToolUse` | 将 `zf` CLI 及工具调用错误摘要脱敏异步上报 Core 审计追踪流。 | 旁路非阻断，执行超时上限 2s。 |

### Hook 决策封闭语义（对齐 ZeroPluginFW ADR-015）
无论原生 `zf hook` 还是扩展 ZPF `zeroflow:hook` 插件，返回的 `hook-decision` 变体严格封闭：仅包含 `allow`、`deny(reason)`、`rewrite(payload)`、`require-approval(reason)`，防止未知变体被误放行。

# 05 核心内置 Agent、Skills、MCP、CLI 与 Hook 规范

> **v3 设计原则（[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)）**：
> 1. **极简内置，全员默认启用**：ZeroFlow Core **只内置支撑工作流运行与编排的最基础 MCP、Skill、Hook 与基础 Agent**；内置 MCP、核心 Skill 与强制 Hook 对**所有 Agent 自动默认启用**，无需在工作流或自定义 Agent 中重复声明；
> 2. **领域能力全量插件化**：所有特定领域工作流（如软件研发流 `feature-delivery`、`hotfix-triage`）、领域角色 Agent（`analyst`/`developer`/`reviewer` 等）、方法论 Skill（`sp-*`）与模板，全部随 **工作流插件包（`.zfw`）** 提供；
> 3. **好用、可靠、稳定，拒绝假大空**：MCP 工具精简正交、按角色裁剪并带完整 JSON Schema；Hook 全部原生实时拦截；Skill 借鉴 `obra/superpowers` 实现轻量常驻 + 渐进披露 + 单一真相源。

---

## 1. ZeroFlow 内置核心 vs 工作流插件边界总览

| 维度 | ZeroFlow Core 唯一内置（全员自动生效） | 工作流插件包（`.zfw`）提供 |
| --- | --- | --- |
| **MCP** | `zeroflow-core`（`zf mcp`，按 Token 角色动态过滤暴露工具） | 领域扩展 MCP（如 GitHub、Jira、数据库、浏览器等） |
| **Hook** | `zf hook pre-tool`（禁原生 Ask + 精准拦截 `.zeroflow/` 直写）<br>`zf hook session-start`（新会话/恢复/压缩后轻量激活核心协议）<br>`zf hook stop`（退出前检查必选交付件与上报状态） | 插件或 Agent 自定义的 `custom_hooks`（如 Lint、安全扫描、格式校验） |
| **Skill** | `zf-core`（≤300 词，**所有 Agent 默认启用**）<br>`zf-orchestrator`（≤400 词，**所有编排角色默认启用**） | 领域工程方法论 Skill（如官方研发插件包提供的 `sp-brainstorming`、`sp-tdd`、`sp-code-review`、`sp-systematic-debugging` 等） |
| **Agent** | `zf.core/orchestrator`（统一编排 Agent，按 Token `scope` 自动切换顶层/子流模式）<br>`zf.core/worker`（极简通用兜底执行 Agent） | 所有领域角色 Agent（如 `analyst`、`architect`、`planner`、`developer`、`reviewer`、`tester`、`debugger`、运维/数据/文档专家等） |
| **Templates / Workflows** | **无**（Core 不内置任何行业文档模板或行业工作流） | 官方预置插件包（`official-feature-delivery.zfw`、`official-hotfix-triage.zfw`）与社区/团队工作流包 |

---

## 2. `agent.md` 规范与内置 2 类基础 Agent

### 2.1 `agent.md` 文件格式（标准 YAML Frontmatter）
每个 Agent（无论核心内置还是插件提供）均以标准 Markdown 定义，顶部必须是**规范 YAML Frontmatter**（磁盘持久化同样必须输出标准 YAML，禁止输出 JSON 块），正文为精简的系统提示词：

```markdown
---
schema: zeroflow-agent/v1
id: developer
name: 工程实现 Agent
description: 遵循 TDD 实现子任务并登记代码 PatchSet 交付件
role_kind: executor                      # orchestrator | executor
# default_runtime / default_model 默认省略，继承 Workspace / Runtime 真实配置，禁止硬编码易过期模型名
skills:
  - sp-test-driven-development
  - sp-verification-before-completion
tools_policy:
  allow_shell: true
  allow_file_write: true
  worktree_isolation: isolated           # inherit | isolated | none
---
你是本工作流中的工程实现 Agent...
```

> 注意：Agent 无需在 Frontmatter 中手写 `zeroflow-core`、`zf-core`、`zf-orchestrator` 或内核强制 Hooks——这些由 ZeroFlow Core 在执行装配期自动注入且不可移除。

### 2.2 Agent 解析顺序与 ID 规范化
- 查找 Agent 时统一调用 `normalize_agent_id` 兼容路径引用（`agents/developer.md`）、命名空间引用（`zf.core/orchestrator`）与纯 ID（`developer`）；
- 解析优先级：**Flow 实例插件包 `package_root` 显式路径 > SQLite 用户针对该 ID 的覆写配置 > `$ZF_HOME/agents/` > ZeroFlow Core 内置**（彻底修复历史版本因未规范化 ID 导致用户编辑配置失效的 Bug）。

### 2.3 ZeroFlow Core 仅内置的 2 个基础 Agent

| ID | 角色名称 | `role_kind` | 核心职责与设计说明 |
| --- | --- | --- | --- |
| `zf.core/orchestrator` | **统一编排 Agent** | `orchestrator` | **合并原 `orchestrator` 与 `sub-orchestrator`**，消除两份 80% 重复的提示词。通过 `zf_flow_status` 返回的 `caller.scope` 自动确定权限边界：<br>- `scope == null`（顶层总编排）：管理顶层节点、作为人类主对话入口，终结 `end` 后调用 `zf_flow_archive` 归档；<br>- `scope == "<wf_key>"`（子工作流编排）：严格隔离在 `<scope>/*` 内，对 `dynamic: true` 执行 `zf_dynamic_expand`，内部 `<scope>/end` 收敛后仅通过 `zf_node_report` 向直接上级汇报。 |
| `zf.core/worker` | **通用执行 Agent** | `executor` | 当用户在画布中新建一个 `kind: task` 节点且未指定领域 Agent 时的开箱兜底角色：读取 `zf_context` 与上游产物、完成 `prompt_brief` 目标、登记声明交付件并通过 `zf_node_report` 选择出口回报。 |

---

## 3. Skills 架构规范（深度借鉴 `obra/superpowers`）

ZeroFlow 彻底摒弃“把所有 `SKILL.md` 全文暴力拼进 System Prompt（25KB+ 重复 4 遍）”的反模式，全面采用 `obra/superpowers` 经实战验证的四项工程机制：

### 3.1 四项核心设计准则
1. **L0 / L1 双层渐进披露（Progressive Disclosure）**：
   - **L0 必载核心层（全员默认启用，总预算 ≤700 词）**：仅包含 `zf-core`（≤300 词）与编排专用 `zf-orchestrator`（≤400 词），并经 `zf hook session-start` 在 `startup|resume|compact` 时自动保活，确保长会话压缩后不失忆；
   - **L1 挂载技能层**：
     - 节点直接显式绑定的 1~2 个核心方法论 Skill：正文严格控制在 **≤500 词**（长范例、模板、排错手册拆到同目录 `references/` 一级子文件按需读取），随节点激活；
     - 工作空间或插件挂载的可选技能池：仅向上下文注入极轻量的 `<available_skills>` 触发索引清单（`id` + `description` + 路径），命中触发条件时再按需读取对应 `SKILL.md`。
2. **CSO 触发描述规范（Claude Search Optimization）**：
   - 每个 `SKILL.md` 的 YAML Frontmatter `description` 必须严格以 **`Use when ...` / `当……时必须使用`** 开头，**只写触发条件与症状，严禁剧透或概括执行步骤**（防止模型看了摘要直接跳过完整技能）。
3. **单一真相源（Single Source of Truth）**：
   - 协议规则**只写在 Core Skill 里一次**，严禁在 `agent.md`、`execenv.rs` 硬编码约束与每次 `prompt` 中重复复制粘贴；
   - MCP 工具参数规范以 MCP `inputSchema` 为唯一真相源，CLI 用法指路 `zf <cmd> --help`，**Skill 正文禁止手抄冗长的 CLI 参数大全与原始 JSON 示例**。
4. **插件技能与具体路径解耦**：
   - 插件包内的领域 Skill（如研发插件的 `sp-brainstorming`）**严禁写死 `builtins/templates/prd.md` 或特定节点名**，一律引导 Agent 从 `zf_context` 动态读取当前节点声明的 `artifacts[].template` 与 `outputs`。

### 3.2 内置 2 个极简核心 Skill 规范

| Skill ID | 启用范围 | Token 预算 | 核心内容（无废话、无命令手册抄写） |
| --- | --- | --- | --- |
| **`zf-core`** | **所有 Agent 默认自动启用** | ≤300 词 | 4 条不可违背的铁律 + 极简反借口表：<br>1. 启动先调 `zf_context` 核对当前节点目标、必填交付件与合法出口；<br>2. 严禁直接修改 `.zeroflow/`，所有交付件经 `zf_artifact_register` 登记；<br>3. 严禁在文本中停下来提问或调原生 Ask，人工确认一律走 `zf_ask` / `zf_permission_request`（若返回 `suspended_waiting_human`，**立刻正常结束本回合等待唤醒，严禁走 `error` 出口**）；<br>4. 节点内可按需用原生子代理加速调研/自审，但收口必须由本人登记交付件并调用 `zf_node_report` 上报所选出口。 |
| **`zf-orchestrator`** | **所有 `orchestrator` 角色默认自动启用** | ≤400 词 | 编排监督铁律 + 状态核对防错门 + 极简反借口表（详细 `zeroflow-plan/v1` 规范外置 `references/plan-schema.md`）：<br>1. 引擎已自动初始化 `start` 与原始需求，直接调 `zf_flow_status` 按 `ready_nodes` 通过 `zf_dispatch(action="run")` 异步派发；<br>2. 被子节点唤醒后**第一步核对 `exit_status`**：`failed`/`interrupted` **绝对禁止调用 `zf_node_complete`**（哪怕该节点无必填产物也严禁误判完成）；<br>3. `completed` 时只看工具自动验收的 `deliverable_check` 齐全性，**不评审内容质量**：缺失必须 `zf_dispatch(action="resume")` 唤醒原会话补齐，齐全则调用 `zf_node_complete` 推进路由；<br>4. 严格遵循 `scope` 隔离：顶层完成 `end` 后调用 `zf_flow_archive`；子编排完成 `<scope>/end` 后仅调用 `zf_node_report` 向直接上级回报。 |

---

## 4. `zeroflow-core` MCP 与 `zf` CLI 同源规范（31 → 14 正交工具）

### 4.1 设计原则：精简正交、角色裁剪、严格 Schema、零转义痛点
- **首选通道**：所有支持 MCP 的 Runtime 优先使用 `zeroflow-core` MCP（免 Shell 引号转义、天然支持中文与多行 Markdown、强类型校验）；
- **动态按角色裁剪 `tools/list`**：`zf mcp` 依据当前 `ZF_RUN_TOKEN` 绑定的角色与能力位，**只向 LLM 暴露其有权调用的工具**（普通 `executor` 仅见 **6 个工具**，子编排见 **12 个**，顶层编排见 **13~14 个**），既省 Token 又从源头消除越权尝试；
- **完整严格 JSON Schema**：彻底消除无 `items` / 无 `properties` 的盲盒参数（如旧版 `zf_ask.fields`、`zf_dynamic_split.items`），并彻底去除泄露 Rust 内部 enum tag 的冗余 `"kind"` 字段；
- **稳健 MCP 协议实现**：
  - `initialize` 支持与客户端协商 `protocolVersion`（兼容 `2024-11-05`、`2025-03-26`、`2025-06-18`）；
  - 阻塞等待人类审批/评审期间，每 15s 发送 `notifications/progress` 保活心跳，并正确响应 `notifications/cancelled` 回收后台任务；
  - 运行期令牌绑定活跃 `agent_run_id` 生命周期（支持会话内自动续期），根除 2 小时硬过期断连。

### 4.2 核心工具集与角色权限矩阵（共 14 个工具，CLI 与 MCP 1:1 同名对齐）

> 角色简写：`Exec` = 执行节点（`executor`）；`Sub` = 子工作流编排（`orchestrator` with `scope`）；`Root` = 顶层总编排（`orchestrator` root）。

| # | MCP 工具名 | 1:1 对应 CLI 命令 | 核心语义与关键 Schema 约束 | `Exec` | `Sub` | `Root` |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | `zf_context` | `zf context` | **执行节点启动首选**：一次返回当前节点任务目标、原始需求、必填交付件（含模板内容/路径）、合法出口列表、上游已登记产物清单与未关闭返工批注 | 允许（仅自身） | 允许（仅 `<scope>`） | 允许 |
| 2 | `zf_artifact_register` | `zf artifact register` | 登记交付件至宿主真相库并单向镜像至 `.zeroflow/`。支持三选一源：`content`（直接传 Markdown 文本，免写临时文件）、`from_path`（文件路径）、`from_git: true`（自动捕获节点 Worktree/工作区代码 PatchSet） | 仅自身声明产物 | 仅 `<scope>/*` | 允许 |
| 3 | `zf_artifact_read` | `zf artifact read` | 渐进式只读查询交付件（合并原 `list`/`inspect`/`recall`/`diff`）：`mode: "list" \| "summary" \| "section" \| "full" \| "diff"`，按需传入 `target`、`section`、`offset/limit`、`from_version/to_version` | 允许（只读） | 允许（只读） | 允许（只读） |
| 4 | `zf_ask` | `zf ask` | 向审批中心发起结构化人类提问（保活热等待 + 超窗优雅挂起唤醒）。**无需传 `kind`**；`questions[]` 具备完整严格 JSON Schema（见 4.3） | 允许 | 允许 | 允许 |
| 5 | `zf_permission_request` | `zf permission request` | 申请高风险/越界操作许可（`title`, `action`, `resource`, `reason`；无需传 `kind`），阻塞/挂起等待人类裁决 | 允许 | 允许 | 允许 |
| 6 | `zf_node_report` | `zf node report` | **唯一**的节点完成上报通道（`output`, `summary`, `artifacts?`）：自动校验本节点必填交付件并在返回值中带回 `deliverable_check`；自动通知直接上级编排并抑制退出重复自动通知 | 仅自身节点 | 仅自身 `<scope>` | **不暴露** |
| 7 | `zf_flow_status` | `zf flow status` | 查询当前作用域的 DAG 拓扑、`ready_nodes`、各已派发 Agent 会话状态（含 `exit_status`）、交付件摘要、节点上报与待处理审批 | **不暴露** | 仅 `<scope>/*` | 全部允许 |
| 8 | `zf_dispatch` | `zf dispatch` | **统一调度工具**（合并原 `dispatch_run`/`node_resume`/`node_send`/`dispatch_cancel`）：`action: "run" \| "resume" \| "cancel"`，`target`、`brief?`、`message?`、`session_id?`；异步立即返回 `run_id` | **不暴露** | 仅 `<scope>/*` | 允许 |
| 9 | `zf_node_complete` | `zf node complete` | 确认节点正常结束且交付件齐全后提交节点完成、刷新 `README.md` 并按 `output` 路由（命中 `review_gate` 时触发审批等待并返回裁决与解锁的 `ready_nodes`） | **不暴露** | 仅 `<scope>/*` | 允许 |
| 10 | `zf_node_rework` | `zf node rework` | 对作用域内指定节点（或动态子任务）触发定向局部返工（`target`, `reason`） | **不暴露** | 仅 `<scope>/*` | 允许 |
| 11 | `zf_dynamic_expand` | `zf dynamic expand` | 展开 `dynamic: true` 节点（合并原 `dynamic_expand` + `dynamic_split`）：省略 `items` 时自动解析上游 `plan_source`；显式传入 `items[]` + `edges[]`（带完整 JSON Schema）时直接裂化 | **不暴露** | 仅 `<scope>` 及内部 | 允许 |
| 12 | `zf_flow_note` | `zf flow note` | 向 `README.md` 编排决策备注区追加记录（`append`） | **不暴露** | 允许 | 允许 |
| 13 | `zf_flow_archive` | `zf flow archive` | 顶层 `end` 节点完成后，打包归档整个工作流至 `.zeroflow/archives/<id>.tar.zst` + `.manifest.json`（`summary?`, `out_path?`） | **不暴露** | **不暴露** | 允许 |
| 14 | `zf_graph_patch` | `zf graph patch` | 仅当 `security_floor.allow_orchestrator_patch == true` 时向顶层编排暴露，附完整扁平 `node` + `edges` Schema，默认走人工确认门禁 | **不暴露** | **不暴露** | 仅显式开启时暴露 |

> **已移除的冗余/危险工具（v3 清理清单）**：
> - 移除 `zf_flow_init`：引擎在启动 Flow 或进入子工作流时自动将原始需求写入真相库/README 并完成 `start` 节点，绝不让 LLM 手工转抄用户需求；
> - 移除 `zf_flow_update`：严禁 LLM 绕过确定性状态机直接覆写 `flow.status`；
> - 移除 `zf_agent_send` / `zf_node_send` / `zf_agent_list` / `zf_agent_inspect` / `zf_approval_status` / `zf_approval_list` / `zf_review_submit` / `zf_artifact_verify` / `zf_flow_events` 等重复或极少使用的外露工具：其核心信息已整合进 `zf_context`、`zf_flow_status`、`zf_node_report` 与 `zf_dispatch`（人工 UI 与开发者 CLI 仍可按需查看完整事件与会话列表）。

### 4.3 严格 JSON Schema 示例（以 `zf_ask` 为例）
彻底杜绝残缺 `"type": "array"`，LLM 直接看 Schema 即可一次调用成功：

```json
{
  "type": "object",
  "required": ["title", "prompt", "questions"],
  "properties": {
    "title": { "type": "string", "description": "提问标题（简明概括决策点）" },
    "prompt": { "type": "string", "description": "背景说明与取舍上下文" },
    "questions": {
      "type": "array",
      "minItems": 1,
      "maxItems": 4,
      "items": {
        "type": "object",
        "required": ["key", "label", "type"],
        "properties": {
          "key": { "type": "string", "description": "字段稳定键名（如 auth_mode）" },
          "label": { "type": "string", "description": "面向人类的清晰问题标签" },
          "type": { "type": "string", "enum": ["single_select", "multi_select", "text", "confirm"] },
          "required": { "type": "boolean", "default": true },
          "options": { "type": "array", "items": { "type": "string" }, "description": "选择题选项（推荐项放首位）" },
          "default_value": { "description": "推荐默认值" }
        }
      }
    }
  }
}
```

### 4.4 `zf` CLI 实用化设计（告别 Windows 引号转义噩梦）
除与上述 14 个 MCP 工具 1:1 对齐的 IPC 子命令外，`zf` 二进制提供三类核心入口：
1. **运行时协议与钩子引擎**：
   - `zf mcp`：stdio MCP Server（内置角色过滤 + 15s progress 心跳 + 取消回收）；
   - `zf hook pre-tool` / `zf hook session-start` / `zf hook stop` / `zf hook post-tool`：单文件跨平台原生 Hook 执行器（<5ms 启动，零 Bash/Node/Python 依赖）。
2. **友好输入方式（全面支持 `--from-file` / `--stdin` 与常用扁平 Flag）**：
   - 所有复杂 JSON 入参命令（`zf ask`、`zf dynamic expand`、`zf graph patch`）均支持 `--from-file <path>` 或 `--json -`（从 stdin 读取）；
   - 高频提问支持免 JSON 扁平写法：
     ```powershell
     zf ask --title "鉴权方案确认" --prompt "请选择新接口鉴权方式" --choice "无状态 JWT (推荐)" --choice "Session Cookie"
     ```
3. **工作流包开发与环境排障工具（离线，无需 `ZF_SOCKET`）**：
   - `zf validate <workflow.zf.yaml | pkg_dir>`：完整校验 DSL、DAG 无环性、以及包内引用的所有 `agents/`、`skills/`、`templates/` 文件存在性与格式合法性；
   - `zf doctor`：一键检测本机已安装 Runtime CLI、版本、登录态与能力分级；
   - `zf market keygen | pack | publish | search | install | verify`：工作流插件包签名与本地市场管理。

---

## 5. 原生实时 Hooks 流水线规范

> **核心变更（v3）**：彻底废弃“等外部子进程退出后再事后跑 `before_tool`”的虚假拦截机制，所有强制 Hook 均通过单文件原生二进制 **`zf hook <event>`** 接入 Runtime 原生钩子实现**执行前实时同步决策**。

### 5.1 内置强制 Hook（所有 Agent 自动启用，不可关闭）

| Hook 命令 | 挂载的原生事件 | 真实实时行为 | 关键防误杀与可靠性设计 |
| --- | --- | --- | --- |
| **`zf hook pre-tool`** | `PreToolUse` (`*`) | 1. 拦截原生交互提问工具（`AskUserQuestion`、`ask_user`、`question`），强制引导走 `zf_ask`；<br>2. 若工作流开启 `security_floor.disallow_native_subagent: true`，拦截原生子代理工具（`Agent`、`Task`、`spawn_agent`）；<br>3. 拦截对 `.zeroflow/` 的直接写入/删除/重命名，引导走 `zf_artifact_register`；<br>4. 若挂载了第三方 ZPF `zeroflow:hook` 扩展插件，通过本地 IPC 同步转发其 `before_tool` 裁决。 | **严格区分路径与正文（根除误杀）**：对 `Write`/`Edit`/`MultiEdit`/`NotebookEdit` 等文件写工具，**只校验目标路径字段**（`file_path`、`path`、`target_file`、`paths`），规范化路径后判断是否落入 `$ZF_WORKSPACE/.zeroflow/`，**绝不扫描文件内容 `content`/`new_string`**！对 Shell 工具解析目标重定向/破坏操作；且底层始终有宿主真相金库兜底。 |
| **`zf hook session-start`** | `SessionStart` (`startup\|resume\|compact`) | 借鉴 `obra/superpowers`：在会话启动、恢复或上下文压缩（Compaction）后，实时查询本地 IPC 获取当前节点状态（`node_key`、缺失必填交付件、待处理返工批注），输出极简（≤200 词）状态提醒与 `zf-core` 铁律注入上下文。 | 彻底解决长会话上下文压缩后模型遗忘 ZeroFlow 协议、忘记登记交付件或误调原生工具的顽疾。 |
| **`zf hook stop`** | `Stop` (`*`) | 当执行节点准备结束回合时，实时查询本地 IPC：<br>- 若存在活跃 `Pending` 审批挂起（`WaitingForApproval`），立即放行允许优雅挂起；<br>- 若仍有必填交付件未登记或尚未调用 `zf_node_report`，返回原生阻断提示（附确切缺失清单）让模型在当前回合当场补齐；<br>- 附带单会话最大阻断计数（默认 2 次），防止极端故障下死循环卡死。 | 将原来需要“子 Agent 退出 → 唤醒编排 Agent → 编排 Agent 查缺失 → 再次唤醒子 Agent”的多次昂贵 LLM 往返压缩为一次原生当场纠正。 |
| **`zf hook post-tool`** | `PostToolUse`（按需审计） | 将工具执行结果摘要与错误事件同步脱敏上报至 Core 审计追踪流（真正打通原设计中空转的 `after_tool` / `audit-and-telemetry`）。 | 旁路非阻断，执行超时上限 2s，绝不拖慢主执行链路。 |

### 5.2 Hook 决策封闭语义（对齐 ZeroPluginFW ADR-015）
无论原生 `zf hook` 还是扩展 ZPF `zeroflow:hook` 插件，返回的 `hook-decision` 变体严格保持**封闭（非 `@open`）**：仅包含 `allow`、`deny(reason)`、`rewrite(payload)`、`require-approval(reason)`，防止未知变体被误放行。

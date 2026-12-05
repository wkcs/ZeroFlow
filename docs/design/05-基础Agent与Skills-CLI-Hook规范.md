# 05 基础 Agent 与 Skills / CLI / Hook 规范

ZeroFlow 开箱即提供一套完整的基础套件（位于仓库 `builtins/`，打包内嵌于二进制并支持工作流包本地覆盖），包含：`agent.md` 规范与 7 个基础角色、4 个基础协议 Skills、统一的 `zf` CLI/MCP 工具，以及 4 个基础强制 Hooks。

---

## 1. `agent.md` 规范与内置角色体系

### 1.1 `agent.md` 文件格式

每个 Agent 通过一个标准的 Markdown 文件定义：顶部为 YAML Frontmatter 元数据，正文为系统提示词（System Prompt）。

```markdown
---
schema: zeroflow-agent/v1
id: developer
name: 工程实现 Agent
role_kind: executor                      # orchestrator | executor
default_runtime: codex
default_model: gpt-5.3-codex
skills:
  - rust-testing-guideline
hooks:
  - cargo-check-on-finish
tools_policy:
  allow_shell: true
  allow_file_write: true
  worktree_isolation: recommended
---
你是 ZeroFlow 工作流中的代码实现 Agent。
请严格按照编排任务说明、架构设计文档与任务拆分边界进行实现...
```

### 1.2 内置 7 类基础 Agent 角色

| ID | 角色名称 | 权限角色 | 典型适用节点 |
| --- | --- | --- | --- |
| `zf.builtin/orchestrator` | **总编排 Agent** | `orchestrator` | 整个工作流实例的总控与人类对话窗口 |
| `zf.builtin/analyst` | 需求澄清 Agent | `executor` | 需求访谈、边界梳理、`prd.md` 编写与提问发起 |
| `zf.builtin/architect` | 方案设计 Agent | `executor` | 技术架构设计、接口契约、`tech-spec.md` 编写 |
| `zf.builtin/planner` | 任务拆分 Agent | `executor` | 拆解子任务与依赖拓扑，生成含 `zeroflow-plan` 块的 `tasks.md` |
| `zf.builtin/developer` | 代码实现 Agent | `executor` | 在 Worktree 或工作区编码并登记 `code` PatchSet |
| `zf.builtin/reviewer` | 审查与验证 Agent | `executor` | 静态检查、单测验证与代码规范自审 |
| `zf.builtin/tester` | 集成测试 Agent | `executor` | 跨模块集成测试、测试报告及二进制产物归档与失败归因 |

---

## 2. 内置基础 Skills 规范

Skills 采用与标准 Agent Skill 一致的目录与 `SKILL.md` 格式，通过 `execenv` 注入到受管 Agent 会话中：

| Skill ID | 适用范围 | 核心教导内容 |
| --- | --- | --- |
| `zf-artifact-protocol` | 所有执行 Agent | 禁止直接操作 `.zeroflow/`；如何写入 `$ZF_STAGE_DIR` 并调用 `zf artifact register`；如何用 `--from-git` 登记代码交付件；如何使用 `zf artifact recall` 按需读取上游文档 |
| `zf-approval-protocol` | 所有 Agent | 禁止在文本中停下来向用户提问；何时以及如何构造结构化表单调用 `zf ask` 或 `zf permission request` |
| `zf-dynamic-planning` | `planner` 类节点 | 如何严格遵循 `zeroflow-plan/v1` Schema 在 Markdown 内嵌可展开的任务 DAG 块、避免环依赖与粒度过碎 |
| `zf-resume-recovery` | `orchestrator` | 新会话启动或中断恢复时，如何阅读 `README.md` 与 `RESUME.md` 并调用 `zf flow status` 接力续跑 |

---

## 3. `zf` CLI 与 `zf mcp` 同源工具手册

ZeroFlow 将底层操作封装为**双形态同源入口**：
- **`zf` CLI**：供终端与允许 Shell 工具的 Agent（如 Codex / Claude Bash）直接调用；
- **`zf mcp`（`zeroflow-core` MCP Server）**：通过标准 stdio MCP 暴露完全一致的工具集与参数 Schema，供不开放通用 Shell 的严格沙箱 Agent 或 IDE 型 Agent 直接调用。

二者在内部均通过 `$ZF_SOCKET`（UDS / Windows Named Pipe）携带 `$ZF_RUN_TOKEN` 向 ZeroFlow Core 发起校验调用。

### 3.1 核心命令与 RBAC 权限矩阵

| 命令 / MCP 工具 | 说明 | `executor` | `orchestrator` | `human` |
| --- | --- | --- | --- | --- |
| `zf artifact register --name <n> [--from <p> \| --from-git]` | 校验并登记交付件至 `.zeroflow`，递增版本号 | 仅限自身当前 Step/Node 声明的交付件 | 允许补充流级记录 | 允许 |
| `zf artifact recall --target <node.name> [--level summary\|section\|full]` | 渐进式召回上游交付件内容与摘要 | 允许（读取有权限的上游） | 全部允许 | 允许 |
| `zf artifact verify [--target <node>]` | 校验必选交付件完整性、模板、BLAKE3 与 Checker 插件 | 仅自身当前目标 | 全部允许 | 允许 |
| `zf artifact diff --target <node.name> [--from v1 --to v2]` | 查询交付件历史与跨版本 Diff | 允许 | 全部允许 | 允许 |
| `zf ask --json '<QuestionPayload>'` | 向审批中心发起单选/多选/文本提问并等待结果 | 允许 | 允许 | - |
| `zf permission request --json '<PermPayload>'` | 请求越权敏感操作许可（如执行迁移/网络命令） | 允许 | 允许 | - |
| `zf review submit --target <node.name>` | 显式推送某版本交付件进入审批面板评审 | 仅自身目标 | 全部允许 | 允许 |
| `zf dispatch run --target <node\|step> --brief "..."` | 派发下一节点或 Step 启动执行 | **拒绝** | **允许** | 允许 |
| `zf dispatch resume --target <node\|step>` | 恢复挂起或中断的会话 | **拒绝** | **允许** | 允许 |
| `zf dispatch cancel --target <node\|step>` | 中止指定节点或 Step | **拒绝** | **允许** | 允许 |
| `zf flow status [--json]` | 获取工作流 DAG 实时状态、版本索引与活跃审批单 | 只读本节点上下文 | 全部允许 | 允许 |
| `zf flow note --append "..."` | 向 `README.md` 编排备注区追加语义记录 | **拒绝** | **允许** | 允许 |
| `zf flow rework --target <subtask> --reason "..."` | 触发局部返工状态迁回 | **拒绝** | **允许** | 允许 |
| `zf graph patch --json '<PatchSpec>'` | 受控工作流图补丁（需工作流开启允许位） | **拒绝** | **允许** | 允许 |

---

## 4. 内置 Hooks 流水线与安全决策语义

Hook 由两层构成：
1. **ZPF 内核插件 Hook（`zeroflow:hook@1.0.0`）**：宿主流水线级拦截（所有 Runtime 通用，包括 `zf.runtime.zero` 与外部适配器事件流）；
2. **Runtime 原生 Hook 映射**：由 `execenv` 投影到 Claude `--settings` hooks 等原生钩子，在工具真正执行前就地拦截，降低无效往返延迟。

### 内置 4 个强制 Hook

| Hook ID | 触发阶段 | 核心行为 | 决策类型 |
| --- | --- | --- | --- |
| `protect-zeroflow-dir` | `before-tool` | 检查文件写入/编辑/Shell 命令是否触及 `.zeroflow/`，直接拒绝并引导使用 `zf artifact register` | 封闭决策（`deny`） |
| `block-native-subagent-and-ask` | `before-tool` | 拦截 Runtime 原生子代理工具（如 `Agent`、`Task`、`spawn_agent`）与原生提问工具（`AskUserQuestion`） | 封闭决策（`deny`） |
| `audit-and-telemetry` | `after-tool` / `on-event` | 脱敏脱密并记录工具执行审计日志到宿主追踪流 | 只读旁路 |
| `stop-deliverable-guard` | `before-stop` | 会话企图结束时核查：必选交付件是否全部登记？若未登记且无活跃 `WaitingForApproval` 挂起单，则**阻断退出**，强制 AI 补齐登记或发起 `zf ask` | 封闭决策（`deny` 退出） |

> **安全性要求（对齐 ZeroPluginFW ADR-015）**：Hook 返回的决策变体 `hook-decision` **严格保持封闭**（非 `@open`），仅包含 `allow`、`deny(reason)`、`rewrite(payload)`、`require-approval(req)`，防止旧版引擎误放行未来未知决策。

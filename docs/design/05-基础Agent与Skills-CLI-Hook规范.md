# 05 基础 Agent 与 Skills / CLI / Hook 规范

ZeroFlow 开箱即提供一套完整的基础套件（位于仓库 `builtins/`，打包内嵌于二进制并支持工作流包本地覆盖），包含：`agent.md` 规范与 **9 个基础角色**、**13 个内置 Skills**（6 个 ZeroFlow 协议 Skill + 7 个参考 Superpowers 的工程方法论 Skill）、统一的 **`zf` CLI / `zf mcp` 同源工具集**、**4 个基础强制 Hooks**，以及 **2 个预定义工作流**（`feature-delivery` 标准特性研发交付流、`hotfix-triage` 缺陷定位与回归修复流）。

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
  - zf-node-execution-protocol
  - zf-artifact-protocol
  - sp-test-driven-development
  - sp-verification-before-completion
hooks:
  - protect-zeroflow-dir
  - block-native-ask
tools_policy:
  allow_shell: true
  allow_file_write: true
  worktree_isolation: recommended
---
你是 ZeroFlow 工作流中的代码实现 Agent。
请严格按照编排任务说明、架构设计文档与任务拆分边界进行实现...
```

### 1.2 内置 9 类基础 Agent 角色

| ID | 角色名称 | 权限角色 | 典型适用节点 |
| --- | --- | --- | --- |
| `zf.builtin/orchestrator` | **总编排 Agent** | `orchestrator`（顶层作用域） | 顶层工作流的总控与人类对话窗口：执行 `zf flow init` 初始化状态与 `README.md`、逐节点派发、只检交付件齐全性（不齐唤醒同一 Agent 打回）、按出口路由，并在 `end` 后调用 `zf flow archive` 打包归档 |
| `zf.builtin/sub-orchestrator` | **子工作流编排 Agent** | `orchestrator`（受限于 `<scope>/*`） | 挂载在 `kind: workflow` 节点上，专责编排该工作流节点内部的所有子节点（含动态拆分/展开），完成后仅通过 `zf node report` 向直接派发它的上级编排 Agent 回报 |
| `zf.builtin/analyst` | 需求澄清 Agent | `executor` | 苏格拉底式需求访谈、边界梳理、`prd.md` 编写与提问发起（内置 `sp-brainstorming`） |
| `zf.builtin/architect` | 方案设计 Agent | `executor` | 多方案权衡、技术架构设计、接口契约、`tech-spec.md` 编写（内置 `sp-architecture-design`） |
| `zf.builtin/planner` | 任务拆分 Agent | `executor` | 原子化任务拆解与依赖拓扑，生成含 `zeroflow-plan` 块的 `tasks.md`（内置 `sp-writing-plans` + `zf-dynamic-planning`） |
| `zf.builtin/developer` | 代码实现 Agent | `executor` | 在 Worktree 或工作区按 Red-Green-Refactor TDD 编码并登记 `code` PatchSet（内置 `sp-test-driven-development`） |
| `zf.builtin/reviewer` | 审查与验证 Agent | `executor` | 两阶段审查（先合规性、后代码质量）+ 命令证据验证（内置 `sp-code-review` + `sp-verification-before-completion`） |
| `zf.builtin/tester` | 集成测试 Agent | `executor` | 跨模块集成/回归测试、真实命令输出证据采集、测试报告归档与失败归因 |
| `zf.builtin/debugger` | 根因诊断 Agent | `executor` | 四阶段系统化调试（复现与取证 → 模式分析 → 最小假设验证 → 根因收敛），产出 `root-cause.md`（内置 `sp-systematic-debugging`） |

> **层级回报原则**：每个节点 Agent 与子工作流编排 Agent 在完成任务后，**只向直接派发它的上一级编排 Agent 回报**（通过 `zf node report`），不得跨层操作或直接修改 `.zeroflow/flows/<id>/README.md`。同时节点内允许使用 Runtime 原生 Subagent 辅助并行探索与自检。

---

## 2. 内置基础 Skills 规范

Skills 采用与标准 Agent Skill 一致的目录与 `SKILL.md` 格式，通过 `execenv` 注入到受管 Agent 会话中，分为 **ZeroFlow 协议类（`zf-*`）** 与 **Superpowers 工程方法论类（`sp-*`）** 两组：

### 2.1 ZeroFlow 编排与执行协议 Skills（6 个）

| Skill ID | 适用范围 | 核心教导内容 |
| --- | --- | --- |
| `zf-orchestration-protocol` | `orchestrator` / `sub-orchestrator` | 五步编排监督生命周期：`zf flow init` 初始化并由 CLI 写入原始需求至 `README.md` → `zf dispatch run` 派发并等待 → 只检交付件是否齐全（不判内容），缺失则 `zf dispatch resume` 唤醒**同一节点 Agent** 打回续跑 → 齐全后 `zf dispatch complete` 按出口提交状态与路由 → `end` 节点检查完毕后由顶层编排调用 `zf flow archive` 打包归档 |
| `zf-node-execution-protocol` | 所有执行 Agent 与子编排 | 节点标准执行闭环：阅读 brief → `zf flow status` / `zf node info` / `zf artifact list` 获取状态 → 合理利用原生 Subagent 完成节点任务 → 输出并 `zf artifact register` 登记交付件 → `zf node report --output <port> --summary "..."` 向直接上级编排 Agent 回报 |
| `zf-artifact-protocol` | 所有执行 Agent | 禁止直接操作 `.zeroflow/`（含 `README.md`）；如何写入 `$ZF_STAGE_DIR` 并调用 `zf artifact register`；如何用 `--from-git` 登记代码交付件；如何使用 `zf artifact list/inspect/recall/diff` 检索上游交付物 |
| `zf-approval-protocol` | 所有 Agent | 禁止使用原生 Ask 工具或在文本中停下来向用户提问；何时以及如何构造结构化表单调用 `zf ask` 或 `zf permission request` |
| `zf-dynamic-planning` | `planner` / `sub-orchestrator` | 如何遵循 `zeroflow-plan/v1` Schema 产出可执行任务 DAG 块，以及子编排如何调用 `zf dispatch expand` / `zf dispatch split` 展开动态子节点 |
| `zf-resume-recovery` | `orchestrator` / `sub-orchestrator` | 新会话启动或中断恢复时，如何只读查阅 `README.md` 与 `RESUME.md` 并调用 `zf flow status --include-events` / `zf flow events` 接力续跑 |

### 2.2 Superpowers 工程方法论 Skills（7 个）

| Skill ID | 适用范围 | 核心方法论 |
| --- | --- | --- |
| `sp-brainstorming` | `analyst` | 需求探索与苏格拉底式澄清：一次聚焦关键不确定性、显式给出 2–3 个权衡选项、锁定边界与验收标准后再成稿 |
| `sp-architecture-design` | `architect` | 先探索代码库实情、提出多套架构方案并对比取舍、明确数据契约/状态机/失败路径与可测试性边界 |
| `sp-writing-plans` | `planner` | 产出字节级可执行的原子化任务计划（精确文件路径、接口契约、验证命令与 DAG 依赖），无隐含前提 |
| `sp-test-driven-development` | `developer` | 严格遵循铁律 `NO PRODUCTION CODE WITHOUT A FAILING TEST FIRST`（Red → Verify Red → Green → Verify Green → Refactor） |
| `sp-systematic-debugging` | `debugger` / `developer` | 四阶段铁律 `NO FIXES WITHOUT ROOT CAUSE INVESTIGATION FIRST`（取证复现 → 模式对比 → 单变量假设验证 → 最小修复与回归测试；连续 3 次修复失败强制升级架构复盘） |
| `sp-code-review` | `reviewer` / `tester` | 两阶段独立审查：Stage 1 需求与规格合规性检查 → Stage 2 代码质量、安全性、边界条件与回归风险审查，分级标注 Blocker / Major / Minor |
| `sp-verification-before-completion` | 所有执行 Agent | 铁律 `NO COMPLETION CLAIMS WITHOUT FRESH VERIFICATION EVIDENCE`：在 `zf node report` 宣称通过前必须运行真实命令并核对退出码与输出 |

---

## 3. `zf` CLI 与 `zf mcp` 同源工具手册

ZeroFlow 将底层操作封装为**双形态同源入口**：
- **`zf` CLI**：供终端与允许 Shell 工具的 Agent（如 Claude Bash / Codex / OpenCode）直接调用；
- **`zf mcp`（`zeroflow-core` MCP Server）**：通过标准 stdio MCP 暴露完全一致的工具集（31 个工具）与参数 Schema，供沙箱 Agent 或 IDE 型 Agent 直接调用。

二者在内部均通过 `$ZF_SOCKET`（UDS / Windows Named Pipe）携带 `$ZF_RUN_TOKEN` 向 ZeroFlow Core 发起校验调用。

### 3.1 核心命令与三层 RBAC 权限矩阵

> 角色说明：`executor`（节点执行 Agent）、`sub-orchestrator`（工作流节点专属编排 Agent，作用域限定 `<scope>/*`）、`root-orchestrator`（顶层总编排 Agent）、`human`（桌面端/人工管理员）。

| 命令 / MCP 工具 | 说明 | `executor` | `sub-orchestrator` | `root-orchestrator` | `human` |
| --- | --- | --- | --- | --- | --- |
| `zf flow init --request "..." [--inputs-json '...']` (`zf_flow_init`) | 初始化工作流（或子工作流）状态，由 CLI 写入原始需求至 `README.md` 并推进 `start` | **拒绝** | 仅自身 `<scope>` | **允许** | 允许 |
| `zf flow status [--scope <k>] [--include-events]` (`zf_flow_status`) | 查询工作流 DAG 状态、节点进度、交付物摘要、已派发 Agent 列表、节点回报与活跃审批 | 只读自身与上游 | 仅自身 `<scope>` | **全部允许** | 允许 |
| `zf flow update --status <st> [--active-node <k>]` (`zf_flow_update`) | 更新工作流级状态并同步刷新 `README.md` / `RESUME.md` | **拒绝** | **拒绝** | **允许** | 允许 |
| `zf flow note --append "..."` (`zf_flow_note`) | 向 `README.md` 编排决策备注区追加记录 | **拒绝** | 允许 | **允许** | 允许 |
| `zf flow rework --target <node> --reason "..."` (`zf_flow_rework`) | 触发局部返工状态迁回 | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf flow events [--limit 50]` (`zf_flow_events`) | 查询工作流确定性审计事件流 | 允许 | 允许 | 允许 | 允许 |
| `zf flow archive [--summary "..."] [--out <path>]` (`zf_flow_archive`) | 收敛 `end` 节点、刷新最终 `README.md` 并打包归档为 `.zeroflow/archives/<id>.tar.zst` + `.manifest.json` | **拒绝** | **拒绝** | **允许** | 允许 |
| `zf node info [--target <node>]` (`zf_node_info`) | 获取当前或指定节点的元数据、所需交付件规格、可用出口及已有上报 | 仅自身 | 仅自身及 `<scope>/*` | **全部允许** | 允许 |
| `zf node report --output <port> --summary "..."` (`zf_node_report`) | 节点 Agent 或子工作流编排向直接上级编排汇报完成消息、交付清单及所选出口（并抑制退出时的重复自动通知） | 仅自身节点 | 仅自身工作流节点 | **拒绝** | - |
| `zf agent list [--node <k>] [--dispatched-by <id>] [--status <st>]` (`zf_agent_list`) | 查询工作流内所有已派发 Agent 的详细会话记录（`run_id`、派发者、`vendor_session_id`、状态） | 允许 | 允许 | **全部允许** | 允许 |
| `zf agent inspect --session <id>` (`zf_agent_inspect`) | 查看单个 Agent 会话的派发谱系与历史收发消息记录 | 允许 | 允许 | **全部允许** | 允许 |
| `zf agent send --to <run_id\|session_id> --message "..." [--output <port>]` (`zf_agent_send`) | **通用 Agent 间点对点发消息与唤醒工具**（按会话 ID 精确定位；子节点主动给上级发消息后，ZeroFlow 不再重复自动发送完成通知） | 允许（同 Flow） | 允许（同 Flow） | **允许** | 允许 |
| `zf artifact register --name <n> [--from <p> \| --from-git]` (`zf_artifact_register`) | 校验并登记交付件至 `.zeroflow/`，自动递增版本并更新 `README.md` | 仅自身声明交付件 | 允许登记 `<scope>/*` | 允许补充登记 | 允许 |
| `zf artifact list [--node <k>] [--latest]` (`zf_artifact_list`) | 列出工作流或指定节点的已登记交付件清单 | 允许 | 允许 | 允许 | 允许 |
| `zf artifact inspect --target <node.name> [--version vN]` (`zf_artifact_inspect`) | 查看交付件元信息、BLAKE3 校验和、大小及版本历史 | 允许 | 允许 | 允许 | 允许 |
| `zf artifact recall --target <node.name> [--level summary\|section\|full]` (`zf_artifact_recall`) | 渐进式召回上游交付件内容与摘要 | 允许 | 允许 | 允许 | 允许 |
| `zf artifact verify [--target <node>] [--completeness-only]` (`zf_artifact_verify`) | 校验必选交付件是否齐全（编排端支持 `--completeness-only` 只检齐全不评内容） | 仅自身 | 仅 `<scope>/*` | **全部允许** | 允许 |
| `zf artifact diff --target <node.name> [--from v1 --to v2]` (`zf_artifact_diff`) | 查询交付件跨版本 Diff | 允许 | 允许 | 允许 | 允许 |
| `zf dispatch run --target <node> --brief "..."` (`zf_dispatch_run`) | **异步**派发下一节点（若为 `kind: workflow` 则拉起子编排 Agent）并立即返回 `run_id` 与派发记录；结束后自动回传并唤醒上级编排 | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf dispatch resume --target <node> [--session <id>] [--message "..."]` (`zf_node_resume`) | **异步**唤醒**同一节点 Agent 会话**继续执行（支持显式指定 `run_id` / `vendor_session_id`），立即返回回执 | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf dispatch send --target <node> --message "..."` (`zf_node_send`) | 向指定节点最新会话异步发送补充指令 | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf dispatch split --target <wf> --json '<SplitSpec>'` (`zf_dynamic_split`) | 动态向 `dynamic: true` 工作流节点注入子任务图 | **拒绝** | 仅自身 `<scope>` | **允许** | 允许 |
| `zf dispatch expand --target <wf>` (`zf_dynamic_expand`) | 按上游 `zeroflow-plan` 计划块展开动态子节点（开启 Plan 门禁时**阻塞**等待审批完成） | **拒绝** | 仅自身 `<scope>` | **允许** | 允许 |
| `zf dispatch complete --target <node> [--output <port>]` (`zf_node_complete`) | 交付件齐全校验通过后提交节点完成、更新 `README.md` 并按出口路由（命中 `review_gate` 时**阻塞**等待评审完成） | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf dispatch cancel --target <node>` (`zf_dispatch_cancel`) | 中止指定节点会话 | **拒绝** | 仅 `<scope>/*` | **允许** | 允许 |
| `zf ask --json '<QuestionPayload>'` (`zf_ask`) | 发起单选/多选/文本提问（对话页弹出选择框并同步审批中心），**阻塞**直至人类回答后返回 | 允许 | 允许 | 允许 | - |
| `zf permission request --json '<PermPayload>'` (`zf_permission_request`) | 请求敏感操作许可（对话页弹出审批框并同步审批中心），**阻塞**直至人类裁决后返回 | 允许 | 允许 | 允许 | - |
| `zf review submit --target <node.name>` (`zf_review_submit`) | 推送交付件进入评审（对话页弹出快捷评审框并同步 Gerrit 审批中心），**阻塞**直至评审完成后返回 | 仅自身 | 仅 `<scope>/*` | 全部允许 | 允许 |
| `zf approval status --id <id>` / `zf approval list` (`zf_approval_status` / `zf_approval_list`) | 查询单个审批单结果或列出待处理审批 | 允许 | 允许 | 允许 | 允许 |
| `zf graph patch --json '<PatchSpec>'` (`zf_graph_patch`) | 受控工作流图补丁（需工作流开启允许位） | **拒绝** | **拒绝** | **允许** | 允许 |

---

## 4. 内置 Hooks 流水线与安全决策语义

Hook 由两层构成：
1. **ZPF 内核插件 Hook（`zeroflow:hook@1.0.0`）**：宿主流水线级拦截（所有 Runtime 通用，包括 `zf.runtime.zero` 与外部适配器事件流）；
2. **Runtime 原生 Hook 映射**：由 `execenv` 投影到 Claude `--settings` hooks、OpenCode permission 等原生钩子，在工具真正执行前就地拦截，降低无效往返延迟。

### 内置 4 个强制 Hook

| Hook ID | 触发阶段 | 核心行为 | 决策类型 |
| --- | --- | --- | --- |
| `protect-zeroflow-dir` | `before-tool` | 检查文件写入/编辑/Shell 命令是否触及 `.zeroflow/`（包括 `README.md`、`RESUME.md`、`events.jsonl`、`archives/`），直接拒绝并引导使用 `zf` CLI/MCP | 封闭决策（`deny`） |
| `block-native-ask` | `before-tool` | 拦截 Runtime 原生提问工具（`AskUserQuestion`、`ask_user`），确保所有人类交互走 `zf ask`；**不再禁止节点内原生 Subagent 工具（`Agent`/`Task`/`spawn_agent`）**，除非工作流显式开启 `security_floor.disallow_native_subagent: true` | 封闭决策（`deny`） |
| `audit-and-telemetry` | `after-tool` / `on-event` | 脱敏脱密并记录工具执行审计日志到宿主追踪流 | 只读旁路 |
| `stop-deliverable-guard` | `before-stop` | 在直跑模式下核查必选交付件是否登记；在编排监督模式下，允许节点返回由上级编排 Agent 根据 `deliverable_check` 决定是否唤醒同一会话打回补齐 | 封闭决策（`deny` / 监督移交） |

> **安全性要求（对齐 ZeroPluginFW ADR-015）**：Hook 返回的决策变体 `hook-decision` **严格保持封闭**（非 `@open`），仅包含 `allow`、`deny(reason)`、`rewrite(payload)`、`require-approval(req)`，防止旧版引擎误放行未来未知决策。

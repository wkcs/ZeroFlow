# 12 · v6.0 四维工程优化、Superpowers 工作流与 RSI 自进化架构

> **版本状态**：v6.0 架构落地设计（已实现核心契约、引擎、编排、CLI、官方插件与端到端测试）。
> 本文系统记录 ZeroFlow v6.0 在借鉴 `obra/superpowers`、`gsd-core` 与 `OpenSpec` 源码基础上，围绕**提示词工程、上下文工程、Harness 工程、Loop 工程**四维度的升级方案，以及**跨会话无损恢复**、**超越原版 Superpowers 的内置官方工作流**和**基于业界前沿实践（DGM / SICA / ACE / RRSI）的递归自我改进（RSI）闭环**。

---

## 1. 背景与设计目标

ZeroFlow v6.0 面向的核心命题是：**让零 AI 经验的普通用户，无需理解提示词工程、上下文工程、Harness 工程与 Loop 工程，也能稳定完成高质量软件工程落地**，并在每次开发完成后让 AI 能够回看完整过程、发现自身不足并持续进化。

为此，v6.0 确立四大支柱：

1. **四维工程全托管（对用户透明）**：把 Prompt 触发纪律、上下文压缩恢复、安全边界护栏与有界返工升级全部沉入 ZeroFlow Core / CLI / Hook / DSL 默认行为中，用户只需用大白话描述需求并在关键门禁做选择或审批。
2. **随时随地跨会话完整恢复**：工作流状态以宿主真值数据库与受管镜像文件（`STATE.json` / `LEDGER.md` / `RESUME.md`）为唯一真相源，配合自动检查点与 `SessionStart(compact)` 恢复注入，杜绝长会话压缩失忆、重复跑已完成节点与裁决丢失。
3. **以 `official-plugins/superpowers/` 全面替代旧内置流**：移除原有的 `feature-delivery` 与 `hotfix-triage`，提供完整覆盖原版 Superpowers 全部 15 项 Skill 能力、并在**确定性状态机、Worktree 物理隔离、多分支收敛、审批挂起唤醒、升级换模型**五个维度全面超越原版插件的官方工作流。
4. **完整开发档案与正则化 RSI 自进化闭环**：记录全过程 `DevTraceSpan`（`agent_turn`、`tool_call`、`hook_decision`、`approval`、`rework` 等），通过 7 维度确定性分析 + Critic/Pruner 正则化过滤 + 人类审批门禁 + ACE 增量 Playbook 回注，实现安全、可验证、可回滚的递归自我改进。

---

## 2. 参考源码借鉴与四维工程优化矩阵

### 2.1 三大参考项目吸收要点

| 参考项目 | 核心借鉴点 | 在 ZeroFlow v6.0 中的工程化落地 |
| --- | --- | --- |
| **`obra/superpowers`** | CSO 触发描述规范（`description: Use ...`）、`fix-loop` 分轮次升级、`resuming` 恢复纪律、两阶段独立审查、`diagnosing-superpowers` 7 维度复盘 | 15 个 `sp-*` Skill 全量按 CSO 与 ≤32KB 约束重构；`escalation_after`/`escalation_model` 自动清会话换模型；7 维度 `run_rsi_analysis` 与强制证据引用 |
| **`gsd-core`** | 确定性下一步路由器（`gsd-next`）、结构化状态文档与检查点、密钥读取防线（`secret-read-guard`）、读取内容注入扫描（`read-injection-scanner`）、上下文压力监控（`context-monitor`） | `compute_next_recommended_action` 单一路由引擎；`STATE.json`（`zeroflow-state/v1`）+ `LEDGER.md` + `RESUME.md`；`hook_rules.rs` 第 5 道密钥防线与 `scan_prompt_injection`；`post-tool` 上下文压力去抖告警 |
| **`OpenSpec`** | 清晰的行为契约（WHEN/THEN）、目标/非目标边界、按意图分流路由（`router.ts`）、稳定低膨胀 Agent 契约（`agent-contract.md`） | `superpowers` 智能分诊 `intake` 三分支（`feature`/`bugfix`/`quick`）；`design-spec` 模板强化 WHEN/THEN；`execenv` 注入精简稳定的「上下文与恢复纪律」与 Top 5 Playbook |

### 2.2 四维工程全托管设计

| 维度 | 用户无需操心的痛点 | ZeroFlow 底层托管机制 |
| --- | --- | --- |
| **提示词工程（Prompt Engineering）** | 不会写结构化 Prompt、不知道什么时候该头脑风暴/调试/写测试 | 极简 Core 3 Agent + 3 Skill（CSO 规范）；`intake` 用大白话提问与 2–3 个推荐选项；`execenv` 自动拼接节点契约、模板、上游召回提示与 Playbook 经验 |
| **上下文工程（Context Engineering）** | 长对话越跑越糊涂、压缩后忘记做过什么、重复执行已完成节点 | `flow_ledger_entries` 记录裁决/延后项/里程碑/升级；`context_checkpoints` 自动落盘；`STATE.json`/`LEDGER.md`/`RESUME.md` 确定性物化；`HookSessionStart` 自动注入禁重跑清单与精确下一步 |
| **Harness 工程（Harness Engineering）** | AI 误读密钥、误改 `.zeroflow/` 真值目录、被外部文档提示词注入劫持、并发改同一文件冲突 | `SecurityFloor.protect_secrets`（默认开启，放行 `.example`/存在性探测，拦截密钥正文读取）；`scan_prompt_injection`（Fail-Open 告警，检出指令劫持/零宽隐形字符）；`worktree: isolated` 物理隔离；`zf wf lint` 第 6 维自动检查 |
| **Loop 工程（Loop Engineering）** | 返工死循环烧 Token、卡在错误思路打转、范围膨胀硬写小改动 | 确定性引擎管理 `on_failure.max_reworks` 有界上限；达到 `escalation_after` 自动清 `resume_session_id` 切换新鲜上下文并按需切换 `escalation_model`（写入 `Escalation` 账本）；`quick-execute:error -> brainstorm` 支持运行期动态升级路径 |

---

## 3. 跨会话无损恢复架构

### 3.1 新增数据表与物化产物

`crates/zf-store/src/schema.rs` 新增 4 张表，并在每次节点完成、挂起审批、触发返工、故障恢复与归档时自动创建检查点并刷新受管镜像：

| 表名 | 职责 | 对应受管文件 |
| --- | --- | --- |
| `flow_ledger_entries` | 记录 `ruling` / `milestone` / `deferred_minor` / `blocker` / `lesson` / `handoff` / `context_pressure` / `escalation` | `LEDGER.md` |
| `context_checkpoints` | 记录触发原因、摘要、推荐下一步动作、快照 JSON 与交接 Markdown | `RESUME.md`、`STATE.json`（`zeroflow-state/v1`） |
| `dev_trace_spans` | 细粒度追踪 `agent_turn`、`tool_call`、`hook_decision`、`approval`、`rework` 等全过程指标 | `journal/trajectory.jsonl`、`journal/DEVELOPMENT_JOURNAL.md`、`journal/summary.json` |
| `rsi_proposals` | 持久化 7 维度改进提案、证据引用、Critic 裁决、静态校验结果与回滚快照 | `$ZEROFLOW_HOME/rsi/playbook.json`、`PLAYBOOK.md` |

### 3.2 一键恢复链路与压缩强重注入（借鉴 Superpowers + GSD）

1. **压缩前自动快照（`PreCompact`）**：`zf hook pre-compact` 触发 `IpcCommand::HookPreCompact`，自动落盘 `pre_compact` 无损检查点、记录 `DevTraceSpan`，并向压缩器返回必须保留的节点目标、禁重跑节点清单、最近裁决与未登记交付件锚点。
2. **新会话/压缩恢复强重注入（`SessionStart/startup|clear|resume|compact`）**：`EngineIpcHandler::handle_hook_session_start` 借鉴 Superpowers `hooks/session-start` 使用 `<EXTREMELY_IMPORTANT>` 强包裹（恢复模式上限 `6000` 字符，启动模式上限 `3200` 字符），重注入：
   - 角色元技能核心铁律（Executor / Orchestrator）与 `using-superpowers` 触发纪律；
   - 当前节点契约锚点（`goal`、`acceptance_criteria`、缺失交付件、失效/待审核项、未关闭评审批注、合法出口）；
   - 跨会话恢复真相包（禁重跑已完成节点清单 `completed_nodes_do_not_rerun`、最近 5 条裁决、延后次要项、最新检查点 ID 与推荐下一步精确 `zf` 命令）；
   - `ZF_SKILLS_DIR` 已装配 Skill 本地路径索引（标注含 `scripts/`、`references/`、`prompts/`、`templates/` 的目录，避免压缩后丢失技能位置），并按宿主区分 Cursor `additional_context` 与 Claude `hookSpecificOutput.additionalContext`（互斥输出防重复注入）。
3. **CLI 与编排自动恢复**：新增 `zf resume`、`zf ledger add/list`、`zf checkpoint create/list/latest`；`svc_chat_orchestrator` 在无 `existing_session_id` 时自动注入 `[跨会话恢复包]`。

---

## 4. 超越原版 Superpowers 的官方插件架构

ZeroFlow 已删除旧版 `official-plugins/feature-delivery` 与 `official-plugins/hotfix-triage`（仅在引擎/编排测试夹具目录保留历史回归样本，启动 `seed_builtin_market` 自动清理旧 `origin == "official"` 残留并严格保留用户 `imported` 插件与 `vaults/` 历史快照），全面替换为 **`official-plugins/superpowers/`（v6.0.0）**。

### 4.1 多分支收敛与快车道动态升级拓扑

```mermaid
flowchart LR
    Start["start"] --> Intake["intake (智能分诊)"]
    Intake -->|feature| Brainstorm["brainstorm (设计规格 + 人工审核)"]
    Brainstorm --> WritePlan["write-plan (DAG 计划 + 人工审核)"]
    WritePlan --> SDD["sdd-execute (动态并发 Worktree 隔离)"]
    Intake -->|bugfix| Debug["debug-diagnose (四阶段根因)"]
    Debug --> BugfixCycle["bugfix-cycle (隔离修复 + 审查)"]
    Intake -->|quick| Quick["quick-execute (隔离快车道)"]
    Quick -->|error 范围膨胀升级| Brainstorm
    SDD --> Verify["verify-and-finish (整分支终审 + 人工审核)"]
    BugfixCycle --> Verify
    Quick --> Verify
    Verify --> Retro["retrospect (7 维度复盘 + RSI 提案)"]
    Retro --> End["end"]
```

确定性引擎在 `unlock_ready_nodes_in_scope` 中采用**固定点循环 + 三态入边分类（`ActiveTaken` / `Pruned` / `Waiting`）**，彻底解决多分支汇聚死锁；在 `finalize_node_completed` 的 `is_error_out` 分支中，当 `Skipped` 目标节点（如 `brainstorm`）被升级重激活为 `Ready` 时，自动通过 BFS 将同作用域沿非 `error` 出边可达的 `Skipped` 后继（如 `write-plan`、`sdd-execute`）复位为 `Pending`，保证动态升级路径畅通无阻。

### 4.2 原版 15 项 Superpowers Skill 完整移植与 ZeroFlow 产物规范改造

ZeroFlow **完整无阉割保留原版 Superpowers 全部 15 个 Skill 目录及 81 份配套文件**（含全部 `scripts/`、`references/`、`prompts/`、`templates/`、`.js`/`.cjs`/`.ts`/`.sh`/`.html`），保持原版目录名（命名空间投影为 `superpowers:<skill>`），同时：
- 在 `execenv` 与 `zf-market` 打包/解包时保留 `scripts/` / `.sh` / `#!` 文件的 `0o755` 可执行位，并向提示词显式注入 `Skill Directory:` 与附属资源清单；
- **将原版默认产物存放规则全面改造为符合 ZeroFlow 规范的受管路径**（严禁污染业务仓库 `docs/superpowers/`、`.superpowers/` 或直写 `.zeroflow/`）：
  - `brainstorming`：`design-spec` 暂存 `$ZF_STAGE_DIR/design-spec.md` → `zf artifact register --name design-spec` → `zf_review_request`；视觉原型脚本 `start-server.sh` 自动落盘 `$ZF_STAGE_DIR/brainstorm/`；
  - `writing-plans`：`impl-plan` 暂存 `$ZF_STAGE_DIR/impl-plan.md`（附 `zeroflow-plan/v1` DAG 块）→ `zf artifact register --name impl-plan` → `zf_review_request`；
  - `subagent-driven-development` / `executing-plans`：`scripts/sdd-workspace` 自动落盘 `$ZF_STAGE_DIR/sdd/<plan>/`；`task-done` 同步里程碑至 `zf ledger`；
  - `diagnosing-superpowers`：工作区迁至 `$ZF_STAGE_DIR/diagnosing/<flow_id>/`，数据对接 `zf journal`，输出经 `zf rsi propose/verify` 衔接 RSI 闭环。

| 原版 Skill 目录 | 超越原版的核心增强 |
| --- | --- |
| `using-superpowers` | 新增 `references/zeroflow-tools.md`，绑定零门槛智能分诊 `intake` 与受控三分支路由 |
| `brainstorming` | 保留完整 Socratic/Builder Check/Visual Companion 脚本，产物走 `$ZF_STAGE_DIR` + 金库 + 人工审核 |
| `writing-plans` | 保留 Bite-Sized/Review Focus/Self-Review，内嵌 `zeroflow-plan/v1` DAG 与展开前审批 |
| `using-git-worktrees` | 联动引擎级 `worktree: isolated` 物理隔离与自动清理 |
| `subagent-driven-development` | 保留全部 4 脚本/8 参考/3 模板，`sdd-workspace` 适配 `$ZF_STAGE_DIR/sdd/` 并接入动态子流 |
| `executing-plans` | 保留 `task-start`/`task-done` 脚本并同步 `zf ledger`，支持快车道 `error -> brainstorm` 升级 |
| `dispatching-parallel-agents` | 联动多 Worktree 并发与独立状态机监控 |
| `test-driven-development` | 保留完整原版铁律与反合理化表，强制代码补丁交付件与 Hook/验收闭环 |
| `systematic-debugging` | 保留完整四阶段与 `find-polluter.sh`，绑定 `root-cause` 交付件 |
| `requesting-code-review` | 保留 `code-reviewer.md`，独立只读两阶段审查并同步 `deferred_minor` 至账本 |
| `receiving-code-review` | 联动结构化评审线程核销与有界返工升级 |
| `verification-before-completion` | Stop Hook + 必填交付件 + 真实退出码证据校验 |
| `finishing-a-development-branch` | 保留安全清理校验，汇总 `zf ledger` 并发起终审人工审批 |
| `writing-skills` | 保留完整 TDD 造技能指南与 `render-graphs.js`，配合 `zf wf lint` 自动校验 |
| `diagnosing-superpowers` | 保留全部 11 个分析 Prompt/4 参考/4 模板，对接 `zf journal` 与正则化 RSI 提案回滚闭环 |

插件包含 **8 个专业 Agent**（`triage-guide`、`architect-designer`、`plan-architect`、`tdd-implementer`、`code-reviewer`、`root-cause-debugger`、`release-finisher`、`rsi-analyst`）、**15 个完整原版 Skill（82 份文件，含 `zeroflow-tools.md`）** 与 **7 个文档模板**，严格保持 ZeroFlow Core 极简（仅 3 Agent + 3 Skill，且全部按 Superpowers 提示词工程标准重写，含 `<EXTREMELY-IMPORTANT>`、Graphviz 决策流程图、Rationalization Table 与 Red Flags）。

---

## 5. 全过程开发档案与业界对标 RSI 自进化闭环

### 5.1 借鉴业界前沿实践

- **Darwin Gödel Machine (DGM) / SICA**：外层评估门禁与版本化档案，禁止未经验证的自我修改直接生效，所有变更保留完整回滚快照。
- **Agentic Context Engineering (ACE)**：采用 **Generator → Reflector → Curator** 增量更新模式（持久化 `$ZEROFLOW_HOME/rsi/playbook.json` 与 `PLAYBOOK.md`），避免整段重写导致上下文坍缩或遗忘历史经验。
- **Regularized RSI (RRSI)**：引入 **Critic / Pruner** 正则化门禁，严格拦截：
  1. 无证据或引用不存在的提案（`pruned_ungrounded`）；
  2. 超过 8KB 编辑预算的膨胀补丁（`pruned_bloat`）；
  3. 缺少泛化触发条件的单案过拟合补丁（`pruned_overfit`）；
  4. 与已应用提案完全重复的补丁（`pruned_duplicate`）。

### 5.2 五阶段 RSI 闭环与安全红线

1. **Trace（全过程记录）**：`orchestrator` 自动记录 `agent_turn`（真实 Token 计量与 prompt hash）与最多 120 条 `tool_call` Span；引擎与 Hook 同步记录 `hook_decision`、`approval`、`rework` 等 Span，归档前自动物化 `journal/DEVELOPMENT_JOURNAL.md`、`summary.json`、`trajectory.jsonl`。
2. **Analyze（7 维度确定性分析）**：`zf rsi analyze` 覆盖 `skill_adherence`、`plan_adherence`、`repeated_work`、`stumbles_and_hooks`、`quality_and_verification`、`context_efficiency`、`cost_and_latency`。
3. **Propose（证据化提案）**：`zf rsi propose` 强制校验受控枚举与非空证据引用（`span:` / `event:` / `thread:` / `node:` / `artifact:` / `flow:`）。
4. **Verify（Critic & 静态校验）**：`zf rsi verify` 执行真实性核验、8KB 预算、防过拟合、防重复以及 `workflow_dsl` 的静态语法与无环 DAG 校验。
5. **Approve → Apply / Rollback（人类最终把关）**：RBAC 强制限定 `RsiTransition` 的 `approve` / `apply` / `rollback` **仅 `RunRole::Human` 可执行**，彻底防止 AI 越权自我篡改。`apply` 保存 `rollback_snapshot` 并增量写入 `playbook.json` / `PLAYBOOK.md`，下一轮任务由 `execenv` 自动筛选 Top 5 相关经验（≤1500 字节）注入节点契约；`rollback` 可一键精确恢复历史状态。

---

## 6. 新增 CLI 与 `zf wf lint` 第 6 维检查

- **跨会话与恢复**：`zf resume`、`zf ledger add|list`、`zf checkpoint create|list|latest`
- **开发档案与轨迹**：`zf journal summary|spans|export`
- **RSI 自进化**：`zf rsi analyze|propose|list|inspect|verify|approve|reject|apply|rollback`
- **`zf wf lint` 第 6 维（Harness & Loop 规范）**：
  - `loop_boundedness`：存在 `error` 返工边但未配置 `on_failure.max_reworks` 时告警；
  - `harness_isolation`：`dynamic: true` 节点未开启 `worktree: isolated` 时告警；
  - `context_budget`：包内 `SKILL.md` 超过 `32,768` 字节时告警；
  - `skill_cso`：包内 `SKILL.md` 缺少 `description: Use ` 时告警。

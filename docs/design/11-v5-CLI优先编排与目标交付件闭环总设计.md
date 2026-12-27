# 11 v5.0 CLI 优先编排与目标交付件闭环总设计

> **架构基线**：本文档完整定义 ZeroFlow v5.0（[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md) 方案 A）的系统架构、接口契约、状态流转与分阶段实施路线图。  
> 细化规范分别见 [05-基础Agent与Skills-CLI-Hook规范](05-基础Agent与Skills-CLI-Hook规范.md) 与 [06-审批中心与Gerrit风格产物评审](06-审批中心与Gerrit风格产物评审.md)。

---

## 1. 重构动因与 11 项需求映射总览

ZeroFlow 的核心使命是：**以目标和结果为导向，帮助用户将日常工作快速沉淀为可工程化落地、可由 AI 稳定执行的工作流**。v5.0 围绕 11 项工程诉求完成系统级重构：

| # | 需求要点 | 核心架构落点 | 关联规范 |
| --- | --- | --- | --- |
| 1 | 提供完善、通用、可大规模工程化的内置工作流编排套件 | 3 内置 Agent + 3 核心 Skill + 4 原生实时 Hook + 双域 `zf` CLI + 极简 3 工具 `zeroflow-ui` MCP | [05](05-基础Agent与Skills-CLI-Hook规范.md) |
| 2 | `zf` CLI 深度参与工作流编排，辅助 AI 完成编排任务 | 新增离线编排设计期命令族 `zf wf init / inspect / assets / node / edge / lint / dry-run` | 第 3 节 / [05](05-基础Agent与Skills-CLI-Hook规范.md) |
| 3 | 工作流以目标和结果为导向建立 | DSL 新增一等 `goal`、`acceptance_criteria`、`description`、`human_review` 与 `goal-to-workflow-patterns` 编排方法论 | 第 3 节 |
| 4 | 节点完成后输出标准交付件（总结/交付件列表/选择出口），由 CLI 直接生成 | `zf node finish` 检查通过后自动物化 `.zf-completion.md` 与同源 `.zf-completion.json` | 第 4 节 |
| 5 | 工具自动检查交付件并整合进返回信息，只检查不代做决定 | 自动检查结果嵌入完成交付件的客观核验章；路由/返工/放行完全由上级编排 Agent 自主决策 | 第 4 节 |
| 6 | Agent 通过 CLI 主动触发完成检查；工作流节点递归查所有子节点；失败打回 | 统一收口 `zf node finish`：递归检查所有非 `skipped` 子节点与孙节点；不完整返回退出码 `3` 打回，不通知上级 | 第 4 节 |
| 7 | 人工审核由 Agent 主动发起，工具检查人工审核交付件是否提供 | 移除引擎自动拉起 `review_gate`；Agent 主动调 `zf_review_request`/`zf review request`，人类裁决自动固化绑定 `version+blake3` 的 `.zf-reviews/*.md` | 第 4 节 / [06](06-审批中心与Gerrit风格产物评审.md) |
| 8 | 节点支持自定义 Agent，执行时自动追加 ZeroFlow 节点要求至系统提示词末尾 | `execenv` 三段式装配：原样前置用户 Agent 提示词 → L1 Skills → 末尾强制追加 `<zeroflow_node_contract>` | 第 5 节 |
| 9 | 将 ZeroFlow 编排/数据 MCP 替换为 CLI，仅强 UI 阻塞交互保留极简 3 工具 MCP | 删除 14 工具 `zeroflow-core`（`zf mcp`）；保留第三方外部 MCP；仅保留 `zf ui-mcp`（`zf_ask` / `zf_review_request` / `zf_permission_request`）及同源 CLI 兜底 | 第 2 节 |
| 10 | 参考 Claude Code `AskUserQuestion` 重新设计极简提问工具 | 重构 `ApprovalPayload::Question` 为 `questions[{header, question, options[{label, description, preview?}], multi_select}]` + 内置「其他」+ `<AskQuestionPanel>` | 第 6 节 / [06](06-审批中心与Gerrit风格产物评审.md) |
| 11 | 产物评审支持 Markdown 渲染、代码高亮与原文位置 Gerrit 批注 | 集成 `highlight.js` + `<GerritArtifactReviewer>`（Markdown `渲染|源码|Diff`，Code `高亮 Diff|高亮源码`，原文正下方行内批注与线程） | 第 7 节 / [06](06-审批中心与Gerrit风格产物评审.md) |

### v5.0 总体架构图

```mermaid
flowchart TB
    subgraph Authoring["阶段 A：目标驱动编排设计期 (CLI + Studio)"]
        UserA["日常工作目标 / 业务需求"]
        Copilot["zf.core/studio-copilot + zf-workflow-studio"]
        WfCLI["zf wf init / inspect / assets / node / edge / lint / dry-run"]
        YAML[".zf.yaml (含 goal / acceptance_criteria / artifacts / human_review)"]
        UserA --> Copilot --> WfCLI --> YAML
    end

    subgraph Runtime["阶段 B：运行执行期 (zf CLI 主干 + 极简 3 工具 zeroflow-ui MCP)"]
        RootOrch["顶层编排 Agent (zf.core/orchestrator, zf-only Shell)"]
        ExecEnv["execenv 三段式装配器 (原提示词 + Skills + 末尾追加 node_contract)"]
        NodeAgent["节点 Agent / 子工作流编排 (自定义或内置)"]
        Hooks["zf hook (pre-tool / session-start / stop / post-tool)"]
        RunCLI["zf context / artifact / node check|finish|accept|rework / dispatch / flow"]
        UiMCP["zeroflow-ui MCP (zf ui-mcp: zf_ask / zf_review_request / zf_permission_request)"]
        ExtMCP["第三方外部 MCP (GitHub / DB / 浏览器，按配置保留)"]
        Vault["Host Truth Vault -> .zeroflow/ 单向只读镜像"]
        ReviewUI["审批中心: AskQuestionPanel + GerritArtifactReviewer"]

        RootOrch -->|"zf dispatch run"| ExecEnv --> NodeAgent
        NodeAgent <-->|"编排/数据/收口 (100% CLI)"| RunCLI
        NodeAgent <-->|"强 UI 阻塞交互 (MCP 保活; Cursor 回退同源 CLI)"| UiMCP
        NodeAgent -.->|"可选扩展"| ExtMCP
        Hooks -.->|"实时拦截 .zeroflow / 原生Ask / 非zf Shell"| NodeAgent
        RunCLI <--> Vault
        UiMCP <-->|"15s progress 心跳 / 超窗退出码 5 挂起唤醒"| ReviewUI
    end

    subgraph Loop["阶段 C：标准交付闭环 (工具只检查不代决策)"]
        Check{"zf node finish 客观检查\n1. 出口合法性\n2. 必填交付件 & BLAKE3\n3. workflow 节点递归核验子节点\n4. 人工审核交付件 (匹配最新版本)"}
        Bounce["退出码 3：打回当前节点 Agent\n附精确缺失与修复清单 (不通知上级)"]
        CompDoc["CLI 直接生成标准节点完成交付件\n.zf-completion.md + .zf-completion.json"]
        Decide["唤醒上级编排 Agent\n自主决定 zf node accept 或 rework / resume"]

        NodeAgent -->|"主动触发 zf node finish"| Check
        Check -->|"不通过"| Bounce --> NodeAgent
        Check -->|"通过"| CompDoc --> Decide
    end
```

---

## 2. 方案 A 通道边界与 `zf-only` 安全白名单

### 2.1 三类通道职责边界

| 通道 | 承载内容 | 启用条件与定位 |
| --- | --- | --- |
| **`zf` CLI**（主干） | 所有编排设计期命令（`zf wf *`）、运行期上下文、交付件登记/读取、节点完成检查与完成件生成、调度、动态展开、归档与图补丁；以及 `zf ask` / `zf review request` / `zf permission request` 同源兜底 | 全员核心通道；所有 Runtime（含不支持 MCP 的 Cursor CLI）均通过 `zf` 完成核心流程 |
| **`zeroflow-ui` MCP**（`zf ui-mcp`） | 仅暴露 3 个强 UI 人机阻塞交互工具：`zf_ask`、`zf_review_request`、`zf_permission_request` | 对支持 MCP 的 Runtime（Claude Code / Codex / OpenCode）自动注入；无角色差异、无需裁剪（Schema 总计约 450 tokens，~200 行薄转发层直连本地 IPC） |
| **第三方外部 MCP** | 用户、工作区或 `.zfw` 插件显式挂载的外部 MCP Server（如 GitHub、Jira、数据库、浏览器等） | 完全保留现有 `resolved_mcps` 挂载机制；若无第三方 MCP 则不向外部 Server 注册多余条目 |

> **彻底下线清单**：旧版 14 工具 `zeroflow-core` MCP 及 `zf mcp` 子命令在 v5.0 中彻底移除；工作区与 SQLite 默认 `mcps` 不再包含 `zeroflow-core`。

### 2.2 统一 CLI 输出与确定性退出码

- **输出格式**：全局支持 `--format json|text`；检测到环境变量 `ZF_RUN_TOKEN` 或非 TTY 环境时**默认输出紧凑 JSON**，降低 AI 解析成本；人工终端默认输出可读文本。
- **确定性退出码**：

| 退出码 | 语义 | Agent 应当如何响应 |
| --- | --- | --- |
| `0` | 执行成功 | 正常继续 |
| `1` | 系统/IPC 通信或内部错误 | 记录错误并排查环境，必要时通过 `zf_ask` 汇报人类 |
| `2` | CLI 参数或输入语法错误 | 根据 stderr 修正参数重试 |
| `3` | 客观检查未通过 / 被打回（如 `zf node finish` 缺交付件或审核未过、`zf wf lint` 存在错误） | 按返回的结构化缺失/问题清单当场补齐后重新提交 |
| `4` | RBAC 权限或子工作流作用域越权 | 停止越权操作，遵循自身 `scope` 边界 |
| `5` | 长时审批挂起（`suspended_waiting_human`） | **立即正常结束本回合等待宿主自动唤醒，严禁走 `error` 出口** |

- **角色感知帮助**：`zf help` 检测到 `ZF_RUN_TOKEN` 时，在顶部优先展示当前角色有权调用的命令速查。

### 2.3 `allow_shell: false` 时的细粒度 `zf-only` 放行机制

编排 Agent（`zf.core/orchestrator`）与只读分析类自定义 Agent 配置 `allow_shell: false` 后，通过双重防线保证「能稳定调用 `zf` CLI，但无法执行任意其他 Shell 命令」：

1. **环境变量与宿主双源校验**：`execenv` 注入 `ZF_ALLOW_SHELL=0|1`，且宿主 IPC `HookPreTool` 会根据该节点真实 `ToolsPolicy` 复核，防止子进程篡改环境变量绕过；
2. **Runtime 权限配置 + `zf hook pre-tool` 严格词法白名单**：
   - 在支持细粒度权限规则的 Runtime（如 Claude Code `--settings hooks.json`）中，当 `allow_shell == false` 时，`permissions.allow` 仅授予 `Bash(zf *)`（绝不授予通配 `Bash`）；
   - 在 `zf hook pre-tool` 拦截到 Shell 工具调用且 `allow_shell == false` 时执行严格词法检查：
     - **允许**：先剥离带**单引号定界符**的安全 heredoc 正文（如 `<< 'EOF'` / `<<'EOF'`，供 `zf ... --stdin` 传入多行 Markdown/JSON，禁止未加单引号导致命令替换）；剩余可执行部分不得包含 `;`、`|`、`||`、`&`、`` ` ``、`$()`、`>`、`>>` 等链式或重定向操作符，且唯一可执行程序必须为 `zf`（或精确匹配 `$ZF_BIN`）；
     - **拒绝**：任何非 `zf` 程序、链式拼接（如 `zf context && rm -rf .`）或命令替换（如 `zf flow note --append "$(cat secret)"`）一律 `deny`，提示 `当前 Agent 处于受限 zf-only 模式，仅允许调用 zf CLI 命令`。

---

## 3. 目标与结果导向 DSL 及 `zf wf *` 编排设计期 CLI

### 3.1 `zeroflow/v1` 向后兼容扩展

在现有 `schema: zeroflow/v1` 上新增目标、验收与人工审核一等字段（保留旧版 `review_gate` 兼容解析）：

```yaml
schema: zeroflow/v1
id: feature-delivery
name: 标准特性研发交付流
version: 5.0.0
goal: "将用户需求高质量交付为经过验证且可合入的代码与文档"
acceptance_criteria:
  - "需求文档与技术方案均已获得人类审核交付件（approved）"
  - "所有研发子任务通过单测、审查与集成验收"

nodes:
  - id: clarify
    name: 需求澄清
    kind: task
    goal: "消除原始需求中的关键歧义，产出范围清晰、可验收的 PRD"
    acceptance_criteria:
      - "核心场景、边界条件与非目标均已明确"
      - "PRD 已获得人类审核通过"
    agent: analyst                 # 可选任意内置 / 插件 / 自定义 Agent
    prompt_brief: "优先针对关键歧义通过 zf_ask 澄清，再登记 PRD。"
    artifacts:
      - name: prd
        type: markdown
        description: "结构化产品需求文档"
        template: templates/prd.md
        path: review/prd.md
        required: true
        review_required: true      # 声明该交付件需具备人工审核通过交付件
    human_review:                  # 兼容旧字段名 review_gate（解析期等价映射）
      required: true
      artifacts: [prd]
      title: "请评审需求澄清文档 (PRD)"
      checklist:
        - "核心业务流程与异常路径是否完整"
        - "验收指标是否可量化"
    outputs:
      - id: next
        label: 进入方案设计
        kind: next
      - id: error
        label: 需求不可行或阻塞
        kind: error
```

### 3.2 编排设计期 `zf wf *` 命令族

`zf wf *` 完全离线或面向当前工作区运行（不依赖活跃 Flow 的 `ZF_SOCKET`），让编排工坊助手（`zf.core/studio-copilot`）和人类开发者能以确定性工具辅助构建与校验工作流：

| 命令 | 职责 | 五维价值 / 关键约束 |
| --- | --- | --- |
| `zf wf init <file>` | `--id <id> --name <name> --goal <goal> [--pattern linear\|parallel\|review-loop]` | 从目标一键生成合法 `zeroflow/v1` 骨架（含唯一 `start`/`end` 与默认出口） |
| `zf wf inspect <file>` | `[--format json\|tree\|mermaid]` | 输出拓扑、节点目标、交付件、审核点、出口与依赖关系 |
| `zf wf assets` | `[--workspace <dir>] [--kind agent\|skill\|runtime\|template\|mcp]` | 查询真实可用资产清单，杜绝 AI 臆造不存在的 ID |
| `zf wf node add <file>` | `--id <id> --name <name> --goal <goal> [--kind task\|workflow] [--agent <id>] [--after <n>] [--before <n>] [--deliverable <name:type:path[:req][:review]>] [--output <id:label:kind>] [--dynamic] [--worktree isolated]` | 原子插入节点并自动维护拓扑连线、`order` 与合法端口 |
| `zf wf node update <file>` | `--id <id> [--goal ...] [--agent ...] [--add-deliverable ...] [--require-review <art>] [--prompt-brief ...]` | 增量修改单节点配置，零破坏其他节点与画布布局 |
| `zf wf node remove <file>` | `--id <id> [--rewire]` | 安全删除节点并可选自动桥接上下游连线 |
| `zf wf edge add\|remove <file>` | `--from <src>[:<output>] --to <dst> [--label <lbl>]` | 维护出口连线并即时执行环检测 |
| `zf wf lint <path>` | 兼容原 `zf validate`，支持 `.zf.yaml` 或 `.zfw` 包目录 | **五维工程检查**：① Schema/DAG 无环 ② 目标完备性 ③ 交付件/模板/审核闭环 ④ 出口连通性 ⑤ 资产引用真实性 |
| `zf wf dry-run <file>` | `[--inputs <json>]` | 静态模拟执行阶段、并发分组、交付件传递与人工审核卡点，先验再跑 |

---

## 4. 节点完成闭环与自主人工审核协议

### 4.1 完整交互时序（`zf node finish` + 自主审核）

```mermaid
sequenceDiagram
    participant A as 节点 Agent / 子工作流编排
    participant R as zf_review_request (MCP/CLI)
    participant H as 人类评审台 (GerritArtifactReviewer)
    participant F as zf node finish (CLI)
    participant E as WorkflowEngine & Vault
    participant P as 上级编排 Agent

    opt 节点涉及人工审核 (human_review.required / review_required)
        A->>R: 登记交付件后主动发起审核 (指定 artifact & version)
        R->>H: 推送审批单 + 15s progress 心跳 (CLI 兜底超窗退出码 5 挂起)
        H->>E: 提交 Approve / Request Changes / Comment + 行内批注
        E->>E: 固化不可变人工审核交付件 .zf-reviews/*.md (绑定 version + blake3)
        E-->>A: 返回裁决与批注 (若需修改, Agent 登记新版本并重新发起审核)
    end

    A->>F: 主动触发 zf node finish --output <exit> --summary "..."
    F->>E: 执行客观检查 (绝不替代 Agent 做语义/路由决策)
    Note over E: 1. 出口合法性<br/>2. 必填交付件完整性与 BLAKE3<br/>3. 若为 workflow 节点: 递归核验全部非 skipped 子节点<br/>4. 人工审核交付件 (匹配最新 artifact version & blake3 为 approved)<br/>(出口 kind==error 时豁免必填与审核通过硬门禁, 仅如实记录状态)

    alt 任一客观检查未通过
        E-->>F: CheckFailed (精确缺失/失效/篡改清单 + 修复指令)
        F-->>A: 退出码 3 (打回当前节点 Agent, 不生成完成件, 不通知上级)
    else 全部检查通过
        E->>E: 直接生成标准节点完成交付件 .zf-completion.md + .zf-completion.json
        E->>P: 投递标准完成交付件并唤醒上级编排 Agent
        F-->>A: 退出码 0 (返回完成交付件路径与检查摘要)
        Note over P: 编排 Agent 审阅完成交付件后自主决定:<br/>zf node accept (推进路由) / zf node rework / zf dispatch resume
    end
```

### 4.2 关键核验规则

1. **递归工作流节点核验**：当 `kind: workflow`（含静态子工作流和 `dynamic: true` 裂化后的动态子工作流）执行 `zf node finish` 时，工具自动递归检查其下**全部非 `skipped` 子节点（及嵌套孙节点）**：
   - 每个子节点的必填交付件已登记且 BLAKE3 校验无篡改；
   - 每个子节点均已产出各自的 `.zf-completion.md` 且 `<scope>/end` 处于完成态；
   - 涉及人工审核的子节点均持有匹配最新版本的 `approved` 人工审核交付件。
2. **`error` 出口豁免与透明记录**：当节点主动选择 `kind: error` 出口回报阻塞/失败时，豁免业务必填交付件齐全与审核通过硬门禁（避免死锁），但工具仍如实执行检查并将「未齐全/未审核」事实完整写入完成交付件，交由上级编排 Agent 决策后续处理（如退回上游、介入排查或升级给人类）。
3. **人工审核交付件防偷换版本绑定**：
   - 落盘路径：`<node_dir>/.zf-reviews/<artifact_name>.review.v<artifact_ver>.r<round>.md`（写入宿主真相金库并单向镜像至 `.zeroflow/`，附 BLAKE3 基线）；
   - 元数据强制记录：`artifact_key`、`reviewed_version`、`reviewed_blake3`、`verdict`（`approved | request_changes | commented`）、`reviewer`、`reviewed_at`、`open_blockers_count`、`threads[]`；
   - 若 Agent 在 `v1` 通过后再次登记生成 `v2`，则 `v1` 的审核交付件**自动标记失效（`stale`）**，`zf node finish` 检查不通过并打回要求针对 `v2` 重新发起 `zf_review_request`。
4. **消除“静默退出误判完成”**：
   - 移除宿主在节点进程退出时自动包装 `auto_completion` 的逻辑，ZeroFlow 不再使用原生 Stop Hook 约束 AI；
   - 节点 Agent 回合结束后，普通节点仅通过 CLI 检查是否已调用 `zf node finish` 生成完成标记（交付件校验由 `zf node finish` 负责，`rework` 时清除完成标记）；
   - 工作流节点在 Agent 结束时先额外检查是否有子节点正处于运行状态，若有则视为正常等待（`waiting_children`）；否则按普通节点逻辑检查完成标记；
   - 未调用 `zf node finish` 时，引擎最多自动发 3 次续跑提醒；仍未收口时以明确 `incomplete_exit` 状态回报上级编排 Agent，**严禁视为节点完成**。
   - 任务确因环境问题、外部依赖、人工打断等阻断时，节点 Agent 执行 `zf node block --reason "<原因>"` 上报阻断（节点置为 `blocked`，写入 `node_blocks` 并清除旧完成标记）；工具自动向直接上级编排发送 `node_blocked` 通知，上级知晓阻断原因、禁止误判完成且不反复重试；人工打断（`interrupt_node`）由工具自动写入 `source=human` 阻断标记并通知上级，整流停止（`interrupt_flow`）仅写阻断标记不自动唤醒。会话因此以 `blocked` 结束，不触发续跑提醒/`incomplete_exit`/`auto_failure`。

### 4.3 标准「节点完成交付件」格式（由 `zf node finish` 直接生成）

同时物化人类/Agent 易读的 `<node_dir>/.zf-completion.md` 与机器易解析的 `<node_dir>/.zf-completion.json`：

```markdown
---
schema: zeroflow-node-completion/v1
flow_id: flow-20261226-01
node_key: clarify
node_kind: task
attempt: 1
chosen_output: next
chosen_output_label: 进入方案设计
check_passed: true
generated_by: zf-cli
generated_at: 2026-12-26T08:30:00Z
---
# 节点完成交付件：`需求澄清` (`clarify`)

## 1. 节点目标
消除原始需求中的关键歧义，产出范围清晰、可验收的 PRD。

## 2. 任务总结（Agent 提交）
已完成需求澄清并产出 PRD v2，通过人类评审且无未解决 Blocker。

## 3. 选择的出口
- 出口 ID：`next`（进入方案设计）
- 预设后继节点：`design`

## 4. 交付件清单
| 交付件 | 来源节点 | 类型 | 版本 | 路径 | 审核状态 | 检查结果 |
| --- | --- | --- | --- | --- | --- | --- |
| `clarify.prd` | `clarify` | markdown | v2 | `01-clarify/review/prd.md` | 已通过 (`r2`) | 通过 |

## 5. 人工审核交付件
- `clarify.prd@v2`：`approved` · 评审交付件 `01-clarify/.zf-reviews/prd.review.v2.r2.md`（0 条未解决 Blocker）

## 6. 工具自动检查结果（客观核验，不替代编排决策）
- 出口合法性：通过
- 必填交付件完整性：通过（1/1）
- 托管文件防篡改（BLAKE3）：通过
- 子工作流递归核验：不适用（普通任务节点）
- 人工审核交付件核验：通过（1/1，均匹配最新版本）
```

---

## 5. 内置核心套件与自定义 Agent 提示词追加规范

### 5.1 内置核心资产清单（详情见 [05](05-基础Agent与Skills-CLI-Hook规范.md)）
- **3 个内置 Agent**：`zf.core/orchestrator`（`allow_shell: false` 走 `zf-only`、`allow_file_write: false`）、`zf.core/worker`、`zf.core/studio-copilot`；
- **3 个内置 Skill**：`zf-core`（L0 全员自动启用，≤350 词）、`zf-orchestrator`（L0 编排自动启用，≤450 词）、`zf-workflow-studio`（含 `references/dsl-spec.md` 与 `references/goal-to-workflow-patterns.md`）；
- **4 个原生实时 Hook**：`zf hook pre-tool`、`zf hook session-start`、`zf hook stop`、`zf hook post-tool`。

### 5.2 三段式 System Prompt 装配（自定义 Agent 自动追加节点要求）

`execenv` 装配任意节点（无论内置、插件或用户自定义 Agent）时，固定按以下顺序拼接 `system_prompt`，保证**用户自定义人设完整保留，且 ZeroFlow 契约处于最高遵循度的末尾位置**：

1. **第一段（原样前置）**：选定 Agent 的原始 `system_prompt`；
2. **第二段（领域增强）**：显式绑定的 L1 Skills 正文与 `<available_skills>` 渐进披露索引；
3. **第三段（末尾强制追加 `<zeroflow_node_contract>`）**：由 ZeroFlow 运行期自动生成，包含：
   - 节点身份（`flow_id`、`node_key`、`kind`、运行目录说明）；
   - 节点目标（`goal`）、验收标准（`acceptance_criteria`）与 `prompt_brief`；
   - 交付件清单、说明、模板路径与 `zf artifact register` 示例；
   - 人工审核要求（明确注明**必须由 Agent 主动调用 `zf_review_request` / `zf review request`，工具不会自动发起**）；
   - 合法出口列表（`output.id` / `label` / `kind`）；
   - 上游可召回产物与未关闭的 Gerrit 返工批注；
   - L0 核心铁律与 `zf` CLI / `zeroflow-ui` MCP 极简速查（收口必须执行 `zf node finish`）。

---

## 6. 类 Claude Code `AskUserQuestion` 极简提问工具

- **精简模型**：`ApprovalPayload::Question` 仅保留 `questions: AskQuestionItem[]`（1~4 题），每题仅包含 `header`（≤12 字）、`question`（完整问句）、`options: AskOption[]`（2~4 项，含 `label`、`description`、可选 `preview`）、`multi_select`；UI 永远内置「其他（自定义输入）」，并兼容反序列化历史 `title/prompt/fields` 记录；
- **双通道入口**：首选 `zeroflow-ui` MCP `zf_ask`（零转义、15s 保活心跳）；同源 CLI 支持单题极简一行语法（`zf ask "问题？" -H "标签" -o "选项A (推荐):说明" -o "选项B:说明"`）及多题 `--stdin` / `--from-file`；
- **复用 UI 组件 `<AskQuestionPanel>`**：在 `InlineApprovalDock` 与 `ApprovalCenterView` 统一提供顶部 Chip 进度栏、选项卡片 + 数字键 `1~4`、可选 `preview` 对比区、内置「其他」与可选备注。

详细契约与 UI 规范见 [06-审批中心与Gerrit风格产物评审](06-审批中心与Gerrit风格产物评审.md)。

---

## 7. 增强型 Gerrit 风格产物评审台

- **全站代码语法高亮**：桌面端引入 **`highlight.js`**（按需静态注册 ~25 种高频语言，基于 CSS 变量适配明/暗双主题），统一升级 `CodeBlock`、`MarkdownContent` 与评审台；
- **统一组件 `<GerritArtifactReviewer>`**：
  - **Markdown 产物**：支持 **`渲染`（默认）| `源码` | `版本 Diff`** 三视图；解析阶段为每个块级元素标注精确源码行区间 `[lineStart, lineEnd]`，支持悬停 `+` 按钮与划选正文浮标（自动捕获 `quoted_snippet`）直接添加批注；
  - **Code / Patch 产物**：支持 **`高亮 Diff`（默认，Unified / Split）| `高亮源码`**，按 `diff --git` 文件路径推断语言逐行高亮，gutter `+` 支持单行及 `Shift+点击` 多行区间；
  - **原文位置内联交互**：批注编辑器、待提交草稿与已有 `InlineCommentThread` 全部**直接内嵌渲染在原文锚定位置正下方**，支持行内回复、`Resolve`/`Reopen`、草稿编辑删除、`N`/`P` 跨线程导航，三视图坐标统一回传精确行号与引用原文给 Agent。

详细交互与线程规范见 [06-审批中心与Gerrit风格产物评审](06-审批中心与Gerrit风格产物评审.md)。

---

## 8. 分阶段代码实施路线图（文档审阅通过后启动）

| 阶段 | 范围与主要改动文件 | 独立验证标准 |
| --- | --- | --- |
| **Phase 1：CLI 主干 + 极简 `zf ui-mcp` + `zf-only` Hook + 提示词追加** | 替换 `crates/zf-cli/src/mcp.rs`（移除 14 工具 `zeroflow-core`，新增 3 工具 `zf ui-mcp`）；升级 `crates/zf-contracts/src/hook_rules.rs` 与 `crates/zf-cli/src/hook.rs`（`zf-only` 词法白名单与退出检查）；升级 `crates/zf-orchestrator/src/execenv.rs`（三段式 `<zeroflow_node_contract>` 追加、无第三方 MCP 时免生成 `mcp.json`）；清理 `plugins/zf-runtime-*`、`crates/zf-store/src/schema.rs`、`builtins/` 与 `official-plugins/` 中旧 `zeroflow-core` 与旧 MCP 工具名引导。 | `cargo clippy --workspace --all-targets -- -D warnings`；单测验证 `zf-only` 白名单放行/拦截矩阵、`execenv` 末尾追加、`zf ui-mcp` 仅暴露 3 工具。 |
| **Phase 2：目标 DSL + 自主审核 + `zf node finish` 递归核验 + `zf wf *`** | 扩展 `crates/zf-contracts/src/dsl.rs`（`goal`/`acceptance_criteria`/`human_review`/`review_required`）；升级 `crates/zf-vault/src/vault.rs`（人工审核交付件 `.zf-reviews/*.md` + 标准完成交付件 `.zf-completion.md/.json` + 递归核验）；升级 `crates/zf-engine/src/engine.rs`、`crates/zf-engine/src/ipc_handler.rs`、`crates/zf-orchestrator/src/orchestrator.rs` & `ipc_handler.rs`（取消自动 `review_gate`、移除静默 `auto_completion`、打通 `zf node finish`/`zf node accept`/`zf review request`）；在 `crates/zf-cli` 新增 `zf wf *` 命令族与统一 `--format json|text` + 退出码 `0~5`。 | 集成测试覆盖：缺交付件打回（exit 3）、更新版本导致审核 `stale`、子工作流递归缺件打回、`error` 出口豁免记录、`zf wf init/node/edge/lint/dry-run` 全链路。 |
| **Phase 3：类 Claude Code `AskUserQuestion` 重构** | 重构 `crates/zf-contracts/src/model.rs` 的 `ApprovalPayload::Question`（附旧数据兼容反序列化）；同步升级 `zf ui-mcp` 的 `zf_ask` Schema 与 `zf ask` 扁平/heredoc CLI；在桌面端新建 `<AskQuestionPanel>` 并接入 `InlineApprovalDock.tsx` 与 `ApprovalCenterView.tsx`。 | 前后端类型检查通过；单测验证新旧提问载荷兼容；桌面端交互测试单选/多选/预览/其他输入/快捷键提交。 |
| **Phase 4：增强型 Gerrit 产物评审台 + 全站高亮 + 端到端回归** | 在 `apps/desktop` 引入 `highlight.js`（静态注册高频语言 + 双主题 CSS Token）；升级 `CodeBlock.tsx` 与 `MarkdownContent.tsx`（块级行区间映射）；实现 `<GerritArtifactReviewer>` 并在 `ApprovalCenterView.tsx` 与 `ArtifactPreview.tsx` 接入；执行全工作区静态检查、单元测试与桌面端构建验收。 | `yarn --cwd apps/desktop build`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo clippy -p zeroflow-desktop --features custom-protocol --all-targets -- -D warnings` 与 `cargo test --workspace` 全部通过。 |

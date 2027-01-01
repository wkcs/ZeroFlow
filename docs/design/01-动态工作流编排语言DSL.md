# 01 动态工作流编排语言（DSL）

## 1. 设计目标与文件格式

ZeroFlow 编排语言以 **`.zf.yaml`** 为标准持久化格式（[ADR-002](../adr/ADR-002-工作流编排DSL格式.md)），同时满足以下四项工程约束：
1. **纯粹的递归 `Workflow / Node` 双层模型（无冗余 `Step` 层）**：节点仅分 4 种类型（`start` / `task` / `workflow` / `end`），普通节点（`task`）与子工作流节点（`workflow`）均支持 `dynamic: true` 动态裂化，单输入端口、多输出端口（仅常规流转 `next` 与异常回退 `error` 两类）通过显式 `edges` 连线；
2. **动态可控、静态可验**：支持“上游节点产出结构化 Plan 决定下游动态子图拓扑”（[ADR-003](../adr/ADR-003-动态编排模式.md)），同时受 `max_nodes`、`max_concurrency`、`require_acyclic` 与可选 `approve_plan_before_expand` 刚性边界保护；
3. **自包含插件资产路径**：所有引用的 `agent`、`skills`、`template` 均优先按工作流插件包（`.zfw`）相对路径解析，彻底解耦宿主内部目录；
4. **声明式与画布双向无损同步**：YAML 存储逻辑真源，UI 布局坐标外置到 `.zf.layout.json`。

---

## 2. `.zf.yaml` 结构规范（`schema: zeroflow/v1`）

### 2.1 顶层结构（`WorkflowSpec`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `schema` | string | 是 | 固定为 `zeroflow/v1` |
| `id` | string | 是 | 工作流唯一标识，正则 `^[a-z][a-z0-9-]{1,63}$` |
| `name` | string | 是 | 人类可读展示名 |
| `version` | semver | 是 | 语义化版本号（如 `2.2.0`），用于市场发布与实例溯源 |
| `description` | string | 否 | 简要描述 |
| `inputs` | map\<InputSpec\> | 否 | 启动工作流实例时向用户采集的参数表单（`type`、`required`、`label`、`default`） |
| `orchestrator` | OrchestratorSpec | 否 | 顶层编排 Agent 配置（缺省自动使用 `zf.core/orchestrator`，可覆写 `runtime`、`model`、`reasoning_effort`、`extra_prompt`） |
| `shared` | SharedConfig | 否 | 工作流级共享配置，所有节点默认继承 |
| `security_floor` | SecurityFloor | 否 | 工作流级安全底线（禁止下层节点放宽） |
| `nodes` | list\<NodeSpec\> | 是 | 顶层节点列表（必须包含 `start` 与 `end` 控制节点） |
| `edges` | list\<EdgeSpec\> | 是 | 显式路由连线列表（`source:source_output -> target`；正向边必须构成无环 DAG，`error` 边可构成有界返工环） |

#### `shared` 全局共享配置字段
> **自动启用原则（[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)）**：ZeroFlow Core 内置的 `zeroflow-core` MCP、`zf hook` 强制安全钩子、`zf-core`（全员）与 `zf-orchestrator`（编排角色）核心 Skill 由内核**自动对所有 Agent 默认启用**，工作流作者**无需**在 `shared` 中重复声明它们！

- `runtime` / `model` / `reasoning_effort`：工作流默认运行时、模型与推理强度（留空则继承 Workspace / Runtime 默认值）。
- `skills`：工作流级额外共享 Skill ID 列表（通常来自本 `.zfw` 插件包的 `skills/` 目录）。
- `hooks`：工作流级追加的扩展 Hook ID 列表（内核强制 Hook 自动前置且不可关闭）。
- `mcp`：工作流级追加的扩展 MCP 服务 ID 列表（`zeroflow-core` 自动强制注入）。
- `env`：非敏感环境变量键值对。

> **清理说明（v3）**：移除早期设计中仅拼进 Prompt 文案、没有任何执行层强制力的 `cli: [...]` 字段（兼容性解析时忽略）；命令执行权限统一由 Agent 的 `tools_policy` 与原生 Hook 管控。

### 2.2 节点结构（`NodeSpec`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | 节点稳定 ID（当前作用域内唯一），正则 `^[a-z][a-z0-9_-]{0,47}$` |
| `order` | u32 | 否 | 用于生成目录序号前缀 `<order:02>-<id>` 与默认展示序 |
| `name` | string | 是 | 节点展示名 |
| `kind` | enum | 否 | `task`（默认，原子执行节点）\| `workflow`（嵌套子工作流节点）\| `start` \| `end` |
| `dynamic` | bool | 否 | 默认 `false`；设为 `true` 时表示该节点在运行期按上游 Plan 或显式拆分指令动态裂化为多实例子 DAG |
| `outputs` | list\<OutputPortSpec\> | 否 | 输出端口定义（`id`、`label`、`kind: next \| error`）；缺省为 `task/workflow` 自动提供 `next` 与 `error`（多分支通过配置多个不同 `id` 的 `next` 出口实现） |
| `agent` | string | 否 | 绑定的 Agent 引用（如插件包内 `agents/developer.md`、Agent ID `developer` 或核心角色 `zf.core/worker`）；`task` 缺省回退至 `zf.core/worker`，`workflow` 缺省回退至 `zf.core/orchestrator` |
| `runtime` / `model` / `reasoning_effort` | string | 否 | 覆盖节点默认运行时与模型 |
| `skills` / `hooks` / `mcp` / `env` | - | 否 | 追加到 `shared` 之上的节点级配置 |
| `worktree` | enum | 否 | `inherit`（默认）\| `isolated`（派发前真实创建独立 Git Worktree，结束后支持合并）\| `none` |
| `workflow` | SubWorkflowSpec | 条件必填 | 仅 `kind: workflow` 配置：包含可选 `orchestrator`（缺省 `zf.core/orchestrator`）、内部 `nodes`（含内部 `start`/`end`）与内部 `edges` |
| `artifacts` | list\<ArtifactSpec\> | 否 | 本节点声明的交付件（由宿主真相金库校验归档并镜像到 `.zeroflow/`） |
| `review_gate` | ReviewGateSpec | 否 | 节点完成提交前是否自动进入 Gerrit 风格审批中心评审 |
| `on_failure` | FailurePolicy | 否 | 失败返工策略（`rework_to`、`max_reworks`、`strategy: targeted_subtasks \| full`） |
| `plan_source` / `constraints` / `join_policy` | - | 条件必填 | 仅当 `dynamic: true` 时使用（见第 4 节） |
| `prompt_brief` | string | 否 | 节点静态任务简报（支持动态变量 `{{task.id}}`、`{{task.title}}`、`{{task.inputs.*}}`） |
| `when` | string | 否 | 无副作用条件表达式；求值为 `false` 时节点标记为 `Skipped` |

### 2.3 交付件声明（`ArtifactSpec`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | string | 是 | 交付件逻辑名（节点内唯一），用于 `zf_artifact_register(name=...)` 与下游召回 `<node_key>.<name>` |
| `type` | enum | 是 | **严格仅限三种**：`markdown` \| `code` \| `binary` |
| `template` | string | 否 | **仅 `type: markdown` 允许配置**，指向插件包内模板相对路径（如 `templates/prd.md`）；登记时强制校验必填 Frontmatter 与章节 |
| `path` | string | 是 | 相对于当前节点交付目录的镜像路径（如 `review/prd.md`），禁止 `..` 与绝对路径 |
| `required` | bool | 否 | 默认 `true`；为 `true` 时未登记通过则节点不可完成 |

> **静态校验规则**：非 `markdown` 类型配置 `template`、路径含 `..`、正向边存在环、或 `workflow` 节点缺少内部 `start`/`end` 时，DSL 校验器必须在加载期报错拒绝。

---

## 3. 配置继承、资产查找与安全底线规则

### 3.1 配置合并优先级
```text
标量字段 (runtime / model / reasoning_effort) 优先级（低 → 高）：
  RuntimeDefaults  <  Workspace 默认  <  Workflow.shared  <  Agent 定义  <  Node 显式声明  <  人工运行期覆盖

集合字段 (skills / hooks / mcp) 合并规则（Additive Merge，去重并集）：
  ZeroFlow Core 必启集（不可移除） ∪ Workspace ∪ Workflow.shared ∪ Node ∪ Agent 定义
```

- **不可削弱的内置必启集**：
  - MCP：`zeroflow-core`（按角色动态过滤工具集）；
  - Hooks：`zf hook pre-tool`、`zf hook session-start`、`zf hook stop`；
  - Skills：`zf-core`（全员）+ `zf-orchestrator`（仅 `role_kind: orchestrator`）。
- **安全底线（`security_floor`）**：
  - `readonly_zeroflow`: 恒为 `true`（不可关闭）；
  - `disallow_native_ask`: 恒为 `true`（不可关闭）；
  - `disallow_native_subagent`: 默认 `false`（允许节点内按需使用原生子代理做只读探索或独立审阅，见 [ADR-007](../adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）；高合规工作流可显式设为 `true` 强制封禁；
  - `allow_orchestrator_patch`: 默认 `false`；仅显式开启时，`zf_graph_patch` 工具才会出现在顶层编排 Agent 的 `tools/list` 中，且默认配合 `require_approval_for_patch: true`。

### 3.2 插件资产查找顺序（彻底解耦 `builtins/`）
当解析节点引用的 `agent`、`skills`、`template`、`mcp`、`hooks` 时，引擎按以下确定性顺序查找：
1. **当前 Flow 实例锁定的插件包快照目录**（`package_root`，位于宿主持久化包存储中，保障运行期版本冻结不受市场升级影响）；
2. **工作空间覆盖层**（用户在该 Workspace 的本地自定义覆盖）；
3. **全局用户扩展层**（SQLite 用户编辑的 Agent / `$ZF_HOME/{agents,skills,mcp,hooks}` / `~/.agents/skills`）；
4. **ZeroFlow Core 极简内置层**（仅 `zf.core/orchestrator`、`zf.core/worker`、`zf-core`、`zf-orchestrator`、`zeroflow-core`）。

> **ID 规范化规则**：查找 SQLite Agent 覆写前，必须先对 `agent` 引用执行 `normalize_agent_id`（兼容 `agents/developer.md`、`zf.core/orchestrator`、`developer`），且插件包内显式路径优先于全局同名 ID，避免不同插件间命名冲突。

---

## 4. 动态编排三大原语

### 4.1 原语一：`dynamic: true` 动态裂化节点（主力模式）
支持将单个 `task` 节点或嵌套 `workflow` 节点在运行期依据上游 `zeroflow-plan/v1` 交付件安全展开为多实例子 DAG：

```mermaid
flowchart LR
    P["task-split (规划节点)"] -->|"登记含 zeroflow-plan 块的 tasks.md"| V["Vault 校验 Plan Schema & 无环性"]
    V -->|"approve_plan_before_expand = true"| G["Approval Hub: 人类审批动态子 DAG"]
    G -->|"Approved"| E["Engine 展开 dev-tasks 动态子工作流"]
    V -->|"approve_plan_before_expand = false"| E
    E --> T1["dev-tasks/auth-module (implement -> self-verify)"]
    E --> T2["dev-tasks/db-schema (implement -> self-verify)"]
    T1 --> T3["dev-tasks/billing-api (depends_on: auth, db)"]
    T2 --> T3
    T3 -->|"满足 join_policy"| J["integration-test"]
```

#### 上游 Plan 块格式（`zeroflow-plan/v1`）
```yaml
schema: zeroflow-plan/v1
summary: 拆分为 3 个开发子任务，auth 与 db 并行，api 汇聚集成
tasks:
  - id: auth-module
    title: 实现 JWT 鉴权中间件
    depends_on: []
    inputs:
      scope: "crates/auth/**"
      acceptance: "无效/过期 Token 返回 401；单测全绿"
      verify_cmd: "cargo test -p auth"
  - id: db-schema
    title: 新增账单表迁移与仓储层
    depends_on: []
    inputs:
      scope: "migrations/**, crates/billing/**"
      acceptance: "迁移幂等、增删改查单测全绿"
      verify_cmd: "cargo test -p billing"
  - id: billing-api
    title: 暴露账单查询接口并接入鉴权
    depends_on: [auth-module, billing-schema]
    inputs:
      scope: "crates/api/billing.rs"
      acceptance: "GET /api/bills 覆盖 401/200/空列表"
      verify_cmd: "cargo test -p api billing"
```

#### 容器约束（`constraints`）
- `max_nodes`（默认 `25`）：防止 LLM 爆炸拆分；
- `max_concurrency`（默认 `3`）：并发信号量上限；
- `require_acyclic`（默认 `true`）：环检测不过立即拒绝；
- `allowed_runtimes` / `allowed_agents`：可选白名单；
- `approve_plan_before_expand`（默认 `false`）：为 `true` 时将子 DAG 提交 `PlanGate` 人工审批后再展开。

### 4.2 原语二：多出口路由与有界返工环（`edges` + `error` 出口 + `on_failure`）
- 正向边（`kind: next`，含单出口与多分支出口）必须构成无环 DAG；
- 异常边（`source_output: error`）允许回指上游节点形成受控返工环，受 `max_reworks`（默认 `3`）约束；
- 集成测试失败时，编排 Agent 可调用 `zf_node_rework(target="dev-tasks/billing-api", reason="...")` 仅重跑受影响子任务，不重跑已通过的兄弟节点。

### 4.3 原语三：受控图补丁（Opt-in `zf_graph_patch`）
仅当 `security_floor.allow_orchestrator_patch: true` 时向顶层编排暴露 `zf_graph_patch`，补丁受环检测、节点数上限与默认人工确认门禁（`require_approval_for_patch: true`）约束，并持久化到运行态 `flow.yaml` 快照与审计事件流。

### 4.4 无副作用条件表达式（`when`）
仅支持只读求值：`inputs.<key>`、`artifacts.<node>.<name>.meta.<field>`、`nodes.<id>.status`、`rework_count`，运算符限 `==`, `!=`, `<`, `<=`, `>`, `>=`, `&&`, `||`, `!`, `in`, `exists(...)`，严禁脚本循环与 I/O。

---

## 5. 工作流插件包 `.zf.yaml` 完整示例（以官方研发插件 `feature-delivery` 为例）

> 注意：本示例属于官方工作流插件包 `official-feature-delivery.zfw`，**非 ZeroFlow Core 硬编码内置**。无需声明 `zeroflow-core` MCP、`zf-*` 核心 Skill 或强制安全 Hook（均由 Core 自动启用），所有领域资源均使用插件包内相对路径。

```yaml
schema: zeroflow/v1
id: feature-delivery
name: 标准特性研发交付流
version: 3.0.0
description: 需求澄清 -> 方案设计 -> 任务拆分 -> 动态并发研发子工作流（TDD + 两阶段审查）-> 集成验收

inputs:
  requirement:
    type: markdown
    required: true
    label: 原始需求描述
  target_branch:
    type: string
    default: main

# orchestrator 省略时自动使用 zf.core/orchestrator 并继承 Workspace 默认 Runtime/Model
security_floor:
  readonly_zeroflow: true
  disallow_native_subagent: false
  disallow_native_ask: true
  allow_orchestrator_patch: false

nodes:
  - id: start
    order: 0
    name: 开始
    kind: start

  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    agent: agents/analyst.md
    skills: [sp-brainstorming]
    artifacts:
      - name: prd
        type: markdown
        template: templates/prd.md
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
      title: 请评审需求澄清文档 (PRD)

  - id: design
    order: 2
    name: 方案设计
    kind: task
    agent: agents/architect.md
    skills: [sp-architecture-design]
    artifacts:
      - name: tech-spec
        type: markdown
        template: templates/tech-spec.md
        path: design/tech-spec.md
    review_gate:
      artifacts: [tech-spec]
      required: true

  - id: task-split
    order: 3
    name: 开发任务拆分
    kind: task
    agent: agents/planner.md
    skills: [sp-writing-plans]
    artifacts:
      - name: task-plan
        type: markdown
        template: templates/task-plan.md
        path: plan/tasks.md
    review_gate:
      artifacts: [task-plan]
      required: true

  - id: dev-tasks
    order: 4
    name: 开发任务执行
    kind: workflow
    dynamic: true
    plan_source: task-split.task-plan
    worktree: isolated
    constraints:
      max_nodes: 30
      max_concurrency: 3
      require_acyclic: true
      approve_plan_before_expand: true
    join_policy: all_success
    workflow:
      # 内部子编排默认使用 zf.core/orchestrator（作用域自动限定为 dev-tasks/*）
      nodes:
        - id: start
          order: 0
          name: 开始
          kind: start
        - id: implement
          order: 1
          name: TDD 编码实现
          kind: task
          agent: agents/developer.md
          skills: [sp-test-driven-development, sp-verification-before-completion]
          prompt_brief: "实现子任务 {{task.id}} ({{task.title}})，作用范围：{{task.inputs.scope}}"
          artifacts:
            - name: code-changes
              type: code
              path: impl/changes.patch
        - id: self-verify
          order: 2
          name: 两阶段审查与单测验证
          kind: task
          agent: agents/reviewer.md
          skills: [sp-code-review, sp-verification-before-completion]
          artifacts:
            - name: verify-report
              type: markdown
              template: templates/verify.md
              path: verify/report.md
        - id: end
          order: 3
          name: 结束
          kind: end
      edges:
        - { id: sub-e1, source: start, source_output: next, target: implement }
        - { id: sub-e2, source: implement, source_output: next, target: self-verify }
        - { id: sub-e3, source: self-verify, source_output: error, target: implement, label: 退回编码 }
        - { id: sub-e4, source: self-verify, source_output: next, target: end }

  - id: integration-test
    order: 5
    name: 集成测试与验收
    kind: task
    agent: agents/tester.md
    skills: [sp-verification-before-completion]
    artifacts:
      - name: test-report
        type: markdown
        template: templates/test-report.md
        path: report/integration.md
      - name: test-bundle
        type: binary
        path: artifacts/trace-and-logs.zip
    on_failure:
      rework_to: dev-tasks
      max_reworks: 3
      strategy: targeted_subtasks

  - id: end
    order: 6
    name: 结束
    kind: end

edges:
  - { id: root-e1, source: start, source_output: next, target: clarify }
  - { id: root-e2, source: clarify, source_output: next, target: design }
  - { id: root-e3, source: design, source_output: next, target: task-split }
  - { id: root-e4, source: design, source_output: error, target: clarify, label: 退回澄清 }
  - { id: root-e5, source: task-split, source_output: next, target: dev-tasks }
  - { id: root-e6, source: task-split, source_output: error, target: design, label: 退回设计 }
  - { id: root-e7, source: dev-tasks, source_output: next, target: integration-test }
  - { id: root-e8, source: integration-test, source_output: next, target: end }
  - { id: root-e9, source: integration-test, source_output: error, target: dev-tasks, label: 退回研发 }
```

---

## 6. 图形编排器与 `.zf.yaml` 双向无损同步（Round-Trip）

逻辑与布局分离：
- **逻辑真源**：`<flow_pkg>/workflow.zf.yaml` 仅存储执行语义、节点/子流定义、连线与交付件声明。
- **旁路布局文件**：`<flow_pkg>/.zf.layout.json` 存储节点坐标 `(x, y)`、尺寸与折叠状态，键为稳定 `node.id`。
- **双向同步**：画布修改通过保留注释与键序的补丁写回 YAML；外部文本新增的节点由 ELK 自动计算布局坐标并增量补全 `.zf.layout.json`，不动已有节点位置。

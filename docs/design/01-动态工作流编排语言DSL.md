# 01 动态工作流编排语言（DSL）

## 1. 设计目标与文件格式

ZeroFlow 编排语言以 **`.zf.yaml`** 为标准持久化格式（[ADR-002](../adr/ADR-002-工作流编排DSL格式.md)），同时满足以下四项约束：
1. **三级分层明确**：清晰表达 `Workflow -> Node -> Step`，`Step` 是最小执行与 Agent 绑定单元；
2. **动态可控**：在不退化为黑盒图灵脚本的前提下，支持“上游节点决定下游节点数量与依赖图”的动态工作流编排（[ADR-003](../adr/ADR-003-动态编排模式.md)）；
3. **声明式与双向同步**：YAML 与桌面图形编排画布 1:1 双向无损转换，UI 布局信息外置到 `.zf.layout.json`；
4. **继承清晰、红线刚性**：支持全局配置共享与局部覆写，同时确保工作流级安全约束不被下层节点削弱。

---

## 2. `.zf.yaml` 结构规范（`schema: zeroflow/v1`）

### 2.1 顶层结构（`Workflow`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `schema` | string | 是 | 固定为 `zeroflow/v1` |
| `id` | string | 是 | 工作流唯一标识，正则 `^[a-z][a-z0-9-]{1,63}$` |
| `name` | string | 是 | 人类可读展示名 |
| `version` | semver | 是 | 语义化版本号（如 `1.2.0`），用于工作流市场发布与实例溯源 |
| `description` | string | 否 | 简要描述 |
| `inputs` | map\<InputSpec\> | 否 | 启动工作流实例时向用户采集的参数表单（类型、默认值、校验） |
| `orchestrator` | OrchestratorSpec | 是 | 总编排 Agent 配置（默认使用 `zf.builtin/orchestrator`，可覆写 `runtime`、`model`、`extra_prompt`） |
| `shared` | SharedConfig | 否 | 全局共享配置，所有节点与 Step 默认继承 |
| `security_floor` | SecurityFloor | 否 | 工作流级安全底线（禁止下层 Node/Step 放宽） |
| `nodes` | list\<NodeSpec\> | 是 | 工作流顶层节点列表（必须构成 DAG） |

#### `shared` 全局共享配置字段
- `runtime` / `model`：工作流默认运行时与模型。
- `skills`：所有 Agent 默认加载的 Skill ID 列表。
- `hooks`：所有 Agent 生效的 Hook ID 列表。
- `cli`：允许执行 Agent 在命令中调用的扩展 CLI 标识列表（`zf` 默认内建授权）。
- `mcp`：全局注入的额外 MCP 服务名列表（`zeroflow-core` 默认强制注入）。
- `env`：非敏感环境变量键值对。

### 2.2 节点结构（`NodeSpec`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | 节点稳定 ID，正则 `^[a-z][a-z0-9_-]{1,47}$` |
| `order` | u32 | 是 | 用于生成 `.zeroflow/flows/<id>/<order:02>-<id>/` 目录前缀与默认排序 |
| `name` | string | 是 | 节点展示名 |
| `mode` | enum | 否 | `standard`（默认）\| `dynamic_dag`（动态子图容器） |
| `depends_on` | list\<string\> | 否 | 前置依赖节点 ID 列表（默认空，即入口节点） |
| `when` | string | 否 | 条件表达式；求值为 `false` 时节点标记为 `Skipped` |
| `agent` | string | 否 | 节点级绑定的 `agent.md` 路径（若定义了 `steps`，则作为未单独绑定 Agent 的 Step 默认值） |
| `runtime` / `model` | string | 否 | 覆盖节点默认运行时与模型 |
| `skills` / `hooks` / `mcp` | list\<string\> | 否 | 追加到 `shared` 之上的节点级配置 |
| `worktree` | enum | 否 | `inherit`（默认）\| `isolated`（为本节点分配独立 Git Worktree）\| `none` |
| `steps` | list\<StepSpec\> | 否 | 子步骤列表（内部也必须构成 DAG）；若省略，则节点自身视作单步原子执行 |
| `artifacts` | list\<ArtifactSpec\> | 否 | 节点级声明的交付件（由引擎核查并在 `.zeroflow/<node>/` 下归档） |
| `review_gate` | ReviewGateSpec | 否 | 节点完成后是否自动提交至 Gerrit 风格审批面板 |
| `transitions` | list\<TransitionSpec\> | 否 | 显式后继路由（支持按输出/结果跳转或返工） |
| `on_failure` | FailurePolicy | 否 | 失败处理（`fail_flow` \| `rework_to` \| `ask_orchestrator`，含 `max_reworks`） |
| `plan_source` / `constraints` / `join_policy` / `item_template` | - | 条件必填 | 仅当 `mode: dynamic_dag` 时使用（见第 4 节） |

### 2.3 步骤结构（`StepSpec`，最小编排单元）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | Step 唯一 ID（节点内唯一） |
| `order` | u32 | 是 | 目录序号前缀：`<node_dir>/<order:02>-<id>/` |
| `name` | string | 是 | Step 展示名 |
| `depends_on` | list\<string\> | 否 | 同一节点内部的前置 Step ID |
| `when` | string | 否 | Step 级条件表达式 |
| `agent` | string | 否 | 单独绑定的 `agent.md`（覆盖 Node 级与模板级 Agent） |
| `runtime` / `model` | string | 否 | 覆盖该 Step 的 Runtime 与模型 |
| `skills` / `hooks` / `mcp` | list\<string\> | 否 | 追加到 Node/Workflow 共享配置之上 |
| `artifacts` | list\<ArtifactSpec\> | 否 | 该 Step 必须产出的交付件（存放于 Step 专属目录之下） |
| `review_gate` | ReviewGateSpec | 否 | Step 级可选人工评审门禁 |
| `prompt_brief` | string | 否 | 静态提示词片段（与编排 Agent 动态组装的上下文合并） |
| `timeout` | duration | 否 | 单 Step 硬超时（默认 `30m`） |

### 2.4 交付件声明（`ArtifactSpec`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `name` | string | 是 | 交付件逻辑名（节点/Step 内唯一），供 `zf artifact register --name <name>` 与下游召回引用 |
| `type` | enum | 是 | **严格仅限三种**：`markdown` \| `code` \| `binary`（除前两类外其余全部归为 `binary`） |
| `template` | string | 否 | **仅 `type: markdown` 允许配置**，指向模板 `.md` 路径；登记时引擎强制校验模板必需章节与 Frontmatter |
| `path` | string | 是 | 相对于当前 Node 或 Step 交付目录的路径（如 `review/prd.md`），禁止 `..` 与绝对路径 |
| `required` | bool | 否 | 默认 `true`；为 `true` 时未登记通过则节点/Step 不可完成 |

> **静态校验规则**：若非 `markdown` 类型配置了 `template` 字段，DSL 校验器必须在加载期报错拒绝。

---

## 3. 配置继承、合并与安全优先级规则

```text
优先级从低到高：
  ZeroFlow 全局默认  <  Workflow.shared  <  Node  <  agent.md Frontmatter  <  Step
                                                                               ▲
安全红线（不可削弱）：Workflow.security_floor + 内置强制策略（只读 .zeroflow / 禁用原生 subagent & ask）
```

具体合并策略：
- **标量字段（`runtime`、`model`、`timeout`）**：高优先级非空值直接覆盖低优先级（若 `Step` 未填，则回退至 `Step.agent.md` 默认值，再回退至 `Node`，再回退至 `Workflow.shared`）。
- **集合字段（`skills`、`hooks`、`mcp`、`cli`）**：按顺序**去重并集**（Additive Merge）；`hooks` 按层序依次挂载执行（`security_floor` Hook 永远优先级最高且不可 `exclude`）。
- **禁用声明的严格性**：`security_floor.disallow_native_subagent` 与 `security_floor.disallow_native_ask` 在 `zeroflow/v1` 中恒为强制开启，任何层级的配置均无法关闭。

---

## 4. 动态编排机制（核心设计）

为在「自由灵活性」与「工程可预测性/可画布预览」之间取得最佳平衡，ZeroFlow 提供**三种正交的动态编排原语**（[ADR-003](../adr/ADR-003-动态编排模式.md)）：

### 4.1 原语一：`mode: dynamic_dag` 动态子图容器节点（主力模式）

针对 **“需求澄清 → 方案设计 → 开发任务拆分 → 开发任务执行 → 集成测试”** 这类典型场景，“开发任务执行”需要拆出多少个子任务、子任务之间谁依赖谁，完全取决于“开发任务拆分”的产出。`dynamic_dag` 的工作流程如下：

```mermaid
flowchart LR
    P["03-task-split (规划节点)"] -->|"产出带 zeroflow-plan 块的 tasks.md"| V["Vault 校验 Plan Schema & DAG 无环性"]
    V -->|"若 approve_plan_before_expand = true"| G["Approval Hub: 人类审批拆分后的子 DAG"]
    G -->|"Approved"| E["Engine 展开 dynamic_dag 容器"]
    V -->|"若 approve_plan_before_expand = false"| E
    E --> T1["01-task-auth (Step 1 -> Step 2)"]
    E --> T2["02-task-db (Step 1 -> Step 2)"]
    T1 --> T3["03-task-api (depends_on: task-auth, task-db)"]
    T2 --> T3
    T3 -->|"满足 join_policy"| J["05-integration-test"]
```

#### Step A：上游规划节点产出结构化 Plan 交付件
规划节点（如 `task-split`）输出一份人类可读的 Markdown 交付件（`plan/tasks.md`），其中必须包含一个标识为 ```` ```zeroflow-plan ```` 的 YAML 块（遵循 `zeroflow-plan/v1` Schema）：

```yaml
schema: zeroflow-plan/v1
summary: 本次拆分为 3 个开发子任务，auth 与 db 可并行，api 依赖前两者
tasks:
  - id: auth-module
    title: 实现 JWT 鉴权中间件
    depends_on: []
    agent: agents/backend-dev.md          # 可选，不填则用 item_template 默认 Agent
    runtime: codex                        # 可选，受限于容器 allowed_runtimes 白名单
    inputs:
      scope: "crates/auth/**"
      acceptance: "通过 JWT 过期与签名篡改单测"
  - id: db-schema
    title: 新增账单表迁移与仓储层
    depends_on: []
    inputs:
      scope: "migrations/**, crates/billing/**"
  - id: billing-api
    title: 暴露账单查询接口并接入鉴权
    depends_on: [auth-module, db-schema]
    inputs:
      scope: "crates/api/billing.rs"
```

#### Step B：容器节点定义展开约束与模板（`dynamic_dag`）
- `plan_source`：引用上游交付件 `<node_id>.<artifact_name>`（如 `task-split.task-plan`）。
- `constraints`（强安全边界）：
  - `max_nodes`（u32，默认 `25`，硬上限防 LLM 爆炸拆分）；
  - `max_concurrency`（u32，默认 `3`，控制同时运行的子任务数）；
  - `require_acyclic`（bool，固定校验无环，发现环立即拒绝展开并要求规划节点修正）；
  - `allowed_runtimes` / `allowed_agents`（可选白名单，防止 Plan 越权指定未授权模型）；
  - `approve_plan_before_expand`（bool，**默认 `false`**；设为 `true` 时，即使 `task-split` 文本本身未设 Review Gate 或已通过，引擎仍会把解析并渲染出的**可视化子 DAG 结构图**呈送审批面板，待用户确认后再真正实例化与派发子任务）。
- `join_policy`：`all_success`（默认，全部成功才放行下游）\| `fail_fast`（任一失败立即中止其余子任务）\| `allow_partial_success`（允许在标记失败子任务后继续，交由编排 Agent 或下游判断）。
- `item_template`：定义每一个动态子任务如何实例化为一个子节点（包含标准 `steps`、各 Step 绑定的 Agent/Runtime/交付件、`worktree: isolated` 与 `review_gate`）。动态变量通过 `{{task.id}}`、`{{task.title}}`、`{{task.inputs.*}}` 注入。

### 4.2 原语二：条件路由与局部返工环（`transitions` 与 `rework_to`）

工作流顶层拓扑本身保持 DAG 以确保静态可视化清晰，而**返工（Rework）**作为受控有界环（Bounded Loop）显式建模在 `transitions` 或 `on_failure` 中：
- **基于交付件或核查结果的条件跳转**：`when: "artifacts.test_report.meta.passed == false"`。
- **定向局部返工**：当 `05-integration-test` 失败并指明是 `billing-api` 子任务导致时，编排 Agent 调用 `zf flow rework --target dev-tasks.billing-api --reason "..."`，引擎仅把 `billing-api`（及其下游受影响节点，如果有）重置为 `Reworking` 并注入失败证据，**无需重跑已经通过的 `auth-module` 与 `db-schema`**。
- **防死循环上限**：每个返工边强制受 `max_reworks`（默认 `3`）约束；耗尽后强制挂起并转交人类在审批面板决策（继续追加次数 / 手动接管 / 终止）。

### 4.3 原语三：编排 Agent 受控图补丁（Opt-in `graph patch`）

当工作流显式声明 `allow_orchestrator_patch: true` 时，面对计划外障碍（如集成测试前发现缺失环境初始化步骤），内置编排 Agent 可调用 `zf graph patch` 在当前未完成节点前插入一个临时 `Node`：
- 补丁同样经过 DAG 无环性校验、节点数上限检查与全局 `security_floor` 约束；
- 可配置 `require_approval_for_patch: true`（默认 `true`），确保人始终掌控工作流结构变更权；
- 所有补丁均持久化到运行态 `.zeroflow/flows/<id>/flow.yaml` 与事件日志，全程可审计。

### 4.4 轻量条件表达式语言（Expr）

为防止脚本化腐蚀画布双向同步能力，`when` 表达式限定为**无副作用纯只读求值语言**：
- **可用上下文**：`inputs.<key>`、`artifacts.<node>.<name>.meta.<field>`、`steps.<id>.status`、`rework_count`。
- **支持运算**：`==`、`!=`、`<`、`<=`、`>`、`>=`、`&&`、`||`、`!`、`in`、括号分组与 `exists(...)`。
- **明确禁止**：循环、函数定义、I/O 调用、任意表达式求值（无 `eval`）。

---

## 5. 端到端完整 DSL 示例：`feature-delivery`

以下示例完整覆盖“需求澄清 → 方案设计 → 开发任务拆分 → 开发任务执行（`dynamic_dag`）→ 集成测试”全链路：

```yaml
schema: zeroflow/v1
id: feature-delivery
name: 标准特性研发交付流
version: 1.0.0
description: 从需求澄清、方案设计到动态拆分开发子任务并集成验收的端到端工作流

inputs:
  requirement:
    type: markdown
    required: true
    label: 原始需求描述
  target_branch:
    type: string
    default: main

orchestrator:
  agent: zf.builtin/orchestrator
  runtime: claude-code
  model: claude-sonnet-4-6

shared:
  runtime: claude-code
  model: claude-sonnet-4-6
  skills:
    - zf-artifact-protocol
    - zf-approval-protocol
  hooks:
    - protect-zeroflow-dir
    - block-native-subagent-and-ask
    - audit-and-telemetry
    - stop-deliverable-guard
  cli: [zf]
  mcp: [zeroflow-core]

security_floor:
  readonly_zeroflow: true
  disallow_native_subagent: true
  disallow_native_ask: true
  allow_orchestrator_patch: false

nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: agents/analyst.md
    artifacts:
      - name: prd
        type: markdown
        template: templates/prd.md
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
      title: "请评审需求澄清文档 (PRD)"

  - id: design
    order: 2
    name: 方案设计
    depends_on: [clarify]
    agent: agents/architect.md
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
    depends_on: [design]
    agent: agents/planner.md
    skills: [zf-dynamic-planning]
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
    depends_on: [task-split]
    mode: dynamic_dag
    plan_source: task-split.task-plan
    constraints:
      max_nodes: 30
      max_concurrency: 3
      require_acyclic: true
      approve_plan_before_expand: true    # 拆完任务先经人类确认动态子 DAG 再展开派发
    join_policy: all_success
    item_template:
      worktree: isolated                  # 每个动态子任务在独立 Git Worktree 执行
      steps:
        - id: implement
          order: 1
          name: 编码实现
          agent: agents/developer.md
          runtime: codex
          model: gpt-5.3-codex
          prompt_brief: "实现子任务 {{task.id}} ({{task.title}})，作用范围：{{task.inputs.scope}}"
          artifacts:
            - name: code-changes
              type: code
              path: impl/changes.patch
        - id: self-verify
          order: 2
          name: 单元测试与自查
          depends_on: [implement]
          agent: agents/reviewer.md
          runtime: claude-code
          artifacts:
            - name: verify-report
              type: markdown
              template: templates/verify.md
              path: verify/report.md
      review_gate:
        artifacts: [code-changes]
        required: true

  - id: integration-test
    order: 5
    name: 集成测试
    depends_on: [dev-tasks]
    agent: agents/tester.md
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
      strategy: targeted_subtasks         # 由编排 Agent 结合失败原因定向返工受影响子任务
```

---

## 6. 图形编排器与 `.zf.yaml` 双向无损同步（Round-Trip）

为了避免用户仅拖拽节点位置就造成 `.zf.yaml` 产生大量无意义 Diff，ZeroFlow 采用**逻辑与布局分离**：
- **逻辑真源**：`<flow_pkg>/workflow.zf.yaml` 仅存储执行语义、节点/Step 属性、依赖边与交付件声明。
- **旁路布局文件**：`<flow_pkg>/.zf.layout.json` 存储节点坐标 `(x, y)`、尺寸、折叠状态、容器展开预览位置与视图缩放参数，键为稳定的 `node.id` / `step.id`。
- **双向同步规则**：
  - **画布 → YAML**：使用保留键序与注释的 AST 补丁器（YAML CST Patching），仅更新被修改的字段，不重写未改动节点的注释与排版；新增 `dynamic_dag` 容器节点在画布上以虚线边界框呈现，支持双击钻取编辑 `item_template` 内部 Step 流。
  - **YAML → 画布**：当文本中被外部编辑器新增了一个未在 `.zf.layout.json` 出现的新节点时，画布自动触发 ELK 分层布局算法为新节点计算坐标并局部补全布局文件，已有节点保持不动。

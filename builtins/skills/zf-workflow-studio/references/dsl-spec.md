# ZeroFlow 工作流 DSL 规范（`zeroflow/v1`）

本文件与 `crates/zf-contracts/src/dsl.rs` 严格一致，供编排工坊助手编写与校验 `draft.workflow.yaml` 参考。

## 顶层字段

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `schema` | string | 是 | 固定为 `zeroflow/v1` |
| `id` | slug | 是 | 匹配 `^[a-z0-9][a-z0-9_-]*$` |
| `name` | string | 是 | 工作流中文显示名称 |
| `version` | string | 是 | 语义版本，例如 `1.0.0` |
| `description` | string | 否 | 工作流简介 |
| `inputs` | map | 否 | 入参定义：`{ key: { type, required, label, default } }` |
| `orchestrator` | object | 否 | 总编排配置：`{ agent, runtime, model, reasoning_effort, extra_prompt }`，默认 `agent: zf.core/orchestrator` |
| `shared` | object | 否 | 工作流级共享层：`{ runtime, model, reasoning_effort, skills[], hooks[], cli[], mcp[], env{} }` |
| `security_floor` | object | 否 | 安全底线：`{ readonly_zeroflow, disallow_native_subagent, disallow_native_ask, allow_orchestrator_patch, require_approval_for_patch }` |
| `autonomy_profile` | enum | 否 | `strict` / `standard`（默认） / `unattended_overnight` |
| `resilience` | object | 否 | 容错自愈：`{ max_auto_retries, retry_backoff_secs, stall_timeout_secs, fallback_chain[], notify_on_blocker }` |
| `nodes` | array | 是 | 节点列表（非空） |
| `edges` | array | 否 | 有向边列表 |

## 节点字段（`nodes[]`）

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `id` | slug | 作用域内唯一，匹配 `^[a-z0-9][a-z0-9_-]*$` |
| `order` | u32 | 展示排序序号 |
| `name` | string | 节点中文名称 |
| `kind` | enum | `start` / `end` / `task`（默认） / `workflow`（嵌套子流程） |
| `dynamic` | bool | 是否启用动态并行裂化 |
| `depends_on` | string[] | 显式前置依赖节点 ID |
| `outputs` | array | 输出端口列表：`[{ id, label, kind }]`，`kind` 为 `next` / `error` / `end` / `branch` |
| `workflow` | object | 当 `kind: workflow` 时的子流程定义：`{ orchestrator?, nodes[], edges[] }` |
| `when` | string | 可选执行条件表达式 |
| `agent` | string | 绑定的 Agent ID（默认 `zf.core/worker`） |
| `runtime` | string | 覆写运行时 ID（可选） |
| `model` | string | 覆写模型 ID（可选） |
| `reasoning_effort` | string | 覆写思考强度（可选） |
| `skills` / `hooks` / `mcp` / `cli` | string[] | 节点级资产绑定 |
| `env` | map | 节点级环境变量 |
| `worktree` | enum | `inherit`（默认） / `isolated` / `none` |
| `artifacts` | array | 交付件列表：`[{ name, type, template?, path, required }]`；`path` 必须为相对路径且不含 `..` |
| `review_gate` | object | 人工评审门禁：`{ artifacts[], required, title? }` |
| `on_failure` | object | 失败策略：`{ rework_to?, max_reworks, strategy? }` |
| `plan_source` | string | 动态节点计划来源，格式 `<node_id>.<artifact_name>` |
| `constraints` | object | 动态裂化约束：`{ max_nodes, max_concurrency, require_acyclic, approve_plan_before_expand, allowed_runtimes[], allowed_agents[] }` |
| `join_policy` | enum | `all_success`（默认） / `fail_fast` / `allow_partial_success` |
| `prompt_brief` | string | 节点级任务指令摘要 |

## 连线字段（`edges[]`）

| 字段 | 类型 | 必填 | 说明 |
| --- | --- | --- | --- |
| `id` | string | 是 | 作用域内唯一边 ID |
| `source` | string | 是 | 源节点 ID |
| `source_output` | string | 否 | 源端口 ID，默认 `next` |
| `target` | string | 是 | 目标节点 ID |
| `label` | string | 否 | 连线说明标签 |

## 最小合法范例

```yaml
schema: zeroflow/v1
id: feature-delivery
name: 标准特性交付流
version: 1.0.0
description: 从方案设计到实现、验证与交付的标准工程工作流
autonomy_profile: standard
resilience:
  max_auto_retries: 1
  retry_backoff_secs: 10
  stall_timeout_secs: 300
  fallback_chain: []
  notify_on_blocker: true
nodes:
  - id: start
    order: 1
    name: 开始
    kind: start
    outputs:
      - id: next
        label: 继续
        kind: next
  - id: design
    order: 2
    name: 技术方案设计
    kind: task
    agent: zf.core/worker
    prompt_brief: 分析需求与代码库边界，输出可评审的技术设计方案。
    artifacts:
      - name: design_doc
        type: markdown
        path: docs/design.md
        required: true
    review_gate:
      artifacts: [design_doc]
      required: true
      title: 方案评审门禁
    outputs:
      - id: next
        label: 通过
        kind: next
  - id: implement
    order: 3
    name: 并行开发实现
    kind: task
    dynamic: true
    worktree: isolated
    agent: zf.core/worker
    constraints:
      max_nodes: 12
      max_concurrency: 4
      require_acyclic: true
      approve_plan_before_expand: true
    prompt_brief: 按技术方案并发实现各个模块并完成单元测试。
    outputs:
      - id: next
        label: 完成
        kind: next
  - id: end
    order: 4
    name: 结束
    kind: end
    outputs: []
edges:
  - id: e-start-design
    source: start
    source_output: next
    target: design
  - id: e-design-impl
    source: design
    source_output: next
    target: implement
  - id: e-impl-end
    source: implement
    source_output: next
    target: end
```

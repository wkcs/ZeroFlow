# `zeroflow-plan/v1` 动态任务计划格式规范

当上游规划节点产出供 `dynamic: true` 节点解析的任务计划时，必须在 Markdown 文档中嵌入标准 ```` ```zeroflow-plan ```` 代码块：

```yaml
schema: zeroflow-plan/v1
summary: 简明概述拆分波次与并行策略
tasks:
  - id: auth-module            # 唯一合法 slug（仅允许 [a-z0-9-_]）
    title: 实现鉴权中间件
    depends_on: []             # 必须无环，且只引用本 tasks 列表中存在的 id
    agent: agents/developer.md # 可选，覆盖默认执行 Agent
    runtime: claude-code       # 可选，须满足 constraints.allowed_runtimes
    inputs:
      scope: "crates/auth/**"
      acceptance: "JWT 校验单元测试全部通过"
      verify_cmd: "cargo test -p auth"
```

## 约束要求
- 顶层 `schema` 必须为 `zeroflow-plan/v1`；
- `tasks` 不能为空，且数量不超过目标容器 `constraints.max_nodes`；
- `depends_on` 必须构成有向无环图（DAG），并行任务禁止写入同一核心文件；
- 动态展开时可直接调用 `zf_dynamic_expand(target="<node>")` 自动解析 `plan_source`，或显式传入 `items` 与 `edges` 直接裂化。

---
name: zf-dynamic-planning
description: 当你需要为下游 `dynamic: true` 节点编写可执行任务拆分计划（`zeroflow-plan/v1`），或作为编排 Agent 将动态节点裂化为并发子任务/子工作流 DAG 时必须使用本技能。
---

# ZeroFlow 动态任务拆分与裂化协议

## 核心铁律（Iron Laws）

1. **严格 Schema 合规**：规划文档中必须包含唯一且合法的 ```` ```zeroflow-plan ```` 代码块，`schema` 必须为 `zeroflow-plan/v1`。
2. **DAG 无环且文件写边界隔离**：禁止任何循环依赖；同一并行层级（无依赖关系的兄弟任务）**严禁修改同一组源文件**，避免 Worktree 合并冲突。
3. **粒度适中、原子可验**：每个子任务应当是一个自包含的工程切片（建议覆盖 1~4 个紧密相关文件、对应明确单测命令），既不可过粗（“实现整个后端”），也不可过碎（“给结构体加一个字段”）。

---

## 1. `zeroflow-plan/v1` 规范格式

```markdown
```zeroflow-plan
schema: zeroflow-plan/v1
summary: 拆分为 3 个子任务：auth 与 db 并行，api 汇聚集成
tasks:
  - id: auth-middleware
    title: 实现 JWT 鉴权中间件与单元测试
    depends_on: []
    inputs:
      scope: "crates/auth/src/jwt.rs, crates/auth/tests/jwt_test.rs"
      acceptance: "无效/过期 Token 返回 401；有效 Token 注入 Claims；单测全绿"
      verify_cmd: "cargo test -p auth"
  - id: billing-schema
    title: 新增账单表迁移与仓储层
    depends_on: []
    inputs:
      scope: "crates/store/src/billing.rs, migrations/004_billing.sql"
      acceptance: "支持账单插入、幂等更新与分页查询；单测全绿"
      verify_cmd: "cargo test -p store billing"
  - id: billing-api
    title: 实现账单查询 HTTP 路由并接入鉴权
    depends_on: [auth-middleware, billing-schema]
    inputs:
      scope: "crates/api/src/billing.rs"
      acceptance: "GET /api/bills 经 JWT 鉴权返回账单列表，覆盖 401/200/空列表用例"
      verify_cmd: "cargo test -p api billing"
```
```

### 字段校验硬约束
- `tasks[].id`：必须为合法 slug（仅小写字母、数字、`-`、`_`，首字符为字母，禁止使用 `start` / `end`），全局唯一；
- `tasks[].depends_on`：仅引用同计划中存在的 `id`，必须构成有向无环图（DAG）；
- 任务总数不可超过下游容器 `constraints.max_nodes` 上限；
- 每个子任务的 `inputs` 建议固定包含 `scope`（文件范围）、`acceptance`（可客观判定的验收标准）与 `verify_cmd`（验证命令）。

---

## 2. 编排 Agent 裂化动态节点的方式

当工作流推进到 `dynamic: true` 节点时，该节点的编排 Agent 有两种裂化方式：

1. **从上游 `plan_source` 自动展开**（遵循 `approve_plan_before_expand` 审批门）：
   - CLI：`zf dispatch expand --target <container_key>`
   - MCP：`zf_dynamic_expand({ "target": "<container_key>" })`
2. **显式自定义子项与连线裂化**：
   - CLI：`zf dispatch split --target <container_key> --items-json '<items>' [--edges-json '<edges>']`
   - MCP：`zf_dynamic_split({ "target": "<container_key>", "items": [...], "edges": [...] })`
   - 若上游计划中各子任务已填 `depends_on`，不传 `edges` 时引擎也会自动生成对应连接边与 `start`/`end` 汇聚边。

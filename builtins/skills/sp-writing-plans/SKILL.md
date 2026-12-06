---
name: sp-writing-plans
description: 当进入开发任务拆分阶段、需要将技术方案分解为粒度精准、文件归属隔离、无环可并行且附带可执行验证命令的实施计划时必须使用本技能。
---

# 可执行开发任务拆分协议（Writing Plans）

## 核心铁律（Iron Law）

**每个拆分出的子任务必须达到“拿到就能无歧义独立执行”的粒度：明确精确文件路径、清晰验收标准、可执行验证命令，且并行任务间零文件写冲突。**

---

## 执行阶段

### 阶段 1：通读上游文档并核对真实文件树
1. 调用 `zf flow status` 与 `zf node info`；
2. 使用 `zf artifact recall` 完整阅读 `clarify.prd` 与 `design.tech-spec`；
3. 检查仓库真实目录与构建/测试配置（`Cargo.toml` / `package.json` 等），确认每个计划中要引用的文件路径与测试命令真实存在且可执行。

### 阶段 2：按“垂直切片 + 文件隔离”拆解任务 DAG
设计子任务拆分时严格遵循以下准则：
1. **文件所有权隔离**：凡是无 `depends_on` 依赖关系的并行子任务，**禁止修改同一个核心实现文件**；若多个任务必须修改同一共享入口（如 `lib.rs`、`main.rs`、`schema.rs`），必须通过显式 `depends_on` 串行化或拆出前置基础契约任务；
2. **先契约后实现，最后集成**：
   - 第 1 层（无依赖）：共享契约/模型/Schema/独立基础设施模块；
   - 第 2 层（依赖第 1 层）：可高度并行的独立业务子模块实现（含各自单测）；
   - 第 3 层（汇聚层）：接线集成与端到端验证；
3. **每个子任务必含四要素**：
   - `scope`：精确的文件路径列表（区分新增 vs 修改）；
   - `acceptance`：客观可判定的完成条件；
   - `verify_cmd`：精确测试/检查命令（如 `cargo test -p zf-engine`）；
   - `depends_on`：最小必要依赖集合，保证无环且不超出 `constraints.max_nodes`。

### 阶段 3：产出符合 `zeroflow-plan/v1` 的任务规划文档
1. 核对模板（如 `builtins/templates/task-plan.md`）的 `required_frontmatter` 与 `required_sections`；
2. 在正文清晰阐述拆分策略、并行拓扑、文件归属矩阵与关键风险，并嵌入严格合法的 ```` ```zeroflow-plan ```` 代码块（遵循 `zf-dynamic-planning` 规范）；
3. 写入 `$ZF_STAGE_DIR/tasks.md`，调用 `zf artifact register --name task-plan --from "$ZF_STAGE_DIR/tasks.md"`（宿主会在登记时自动校验 `zeroflow-plan/v1` 语法！）；
4. 调用 `zf artifact verify --target-node "$ZF_NODE_ID" --completeness-only` 确认齐全；
5. 调用 `zf node report --output next --summary "<任务总数、并行波次与依赖拓扑摘要>"` 向编排 Agent 回报。

---

## 借口反制表（Rationalization Prevention）

| 常见借口 | 反制事实 |
| --- | --- |
| “只写任务标题，不写具体文件路径和验证命令” | 缺乏路径与验证命令会导致下游 Developer 猜测范围并遗漏测试，必须精确到文件与命令。 |
| “把所有功能塞进 1 个大任务省事” | 过粗任务无法并行、上下文膨胀且失败时无法局部返工。 |
| “把一个文件拆成 5 个并行任务” | 多任务并发写同一文件必然造成合并冲突与覆盖，必须通过所有权隔离或显式依赖避免。 |

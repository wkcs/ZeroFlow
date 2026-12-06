---
name: sp-writing-plans
description: Use when decomposing a technical specification into an acyclic, file-isolated, executable task DAG plan.
---

# 可执行开发任务拆分协议（Writing Plans）

## 铁律
**每个拆分出的子任务必须达到“拿到就能无歧义独立执行”的粒度：明确精确文件路径、客观验收标准、可执行验证命令，且并行任务间零文件写冲突。**

## 执行要点
1. **核对真实文件树与构建命令**：调用 `zf_context` 与 `zf_artifact_read` 通读上游 PRD 与 Tech Spec，核对真实项目目录及构建/测试命令。
2. **垂直切片与文件所有权隔离**：
   - 无 `depends_on` 依赖的并行子任务**严禁修改同一核心实现文件**；共享入口文件通过前置基础层任务或显式 `depends_on` 串行化；
   - 按“契约/基础层 → 并发业务切片层 → 集成汇聚层”分层建图；
   - 每个任务在 `inputs` 中显式给出 `scope`（精确文件列表）、`acceptance`（客观验收标准）、`verify_cmd`（可执行命令）。
3. **嵌入合法 `zeroflow-plan/v1` 代码块**：按 `zf_context` 声明的模板编写文档，内嵌标准 ```` ```zeroflow-plan ```` YAML 块（`schema: zeroflow-plan/v1`，ID 唯一且仅含 `[a-z0-9-_]`，DAG 无环且数量不超容器上限；不要在任务项中指定或自造 `agent`/`runtime`，动态裂化时将严格继承工作流配置）。
4. **登记与汇报**：经 `zf_artifact_register` 登记（宿主将自动校验计划块语法）后调用 `zf_node_report`。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “只写任务标题，不写具体文件路径和验证命令” | 缺路径与命令会让下游猜测范围并漏测。 |
| “塞进 1 个大任务省事” | 过粗任务无法并行、上下文膨胀且失败无法局部返工。 |
| “把同一核心文件拆给 3 个并行任务” | 必然造成合并冲突与覆盖，必须所有权隔离或串行依赖。 |

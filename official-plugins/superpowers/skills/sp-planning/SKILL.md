---
name: sp-planning
description: 当已获批设计规格需要拆解为原子可执行任务、并发依赖 DAG 与验证门禁建议时使用
---

# 可执行计划与依赖拆分（`sp-planning`）

## 核心原则
以已批准的 `brainstorm.design-spec` 为唯一权威（`zf read brainstorm.design-spec --full`），**绝不**在本节点直接编写业务代码。

## 执行步骤
1. **原子任务拆解**：每个任务应可在单个干净上下文中完成并独立验证，明确：
   - 精确文件路径与写入范围（`scope`）；
   - 关键接口签名与类型契约；
   - 上下游消费/产出锚点；
   - 晚绑定验证建议（`verify_cmd`，供 L3 门禁与任务验收使用）。
2. **并发无冲突校验**：将互不修改同一关键文件的任务归入同一并发波次（Wave），确保依赖严格无环。
3. **内嵌 `zeroflow-plan/v1` DAG**：在文末附带标准 YAML 代码块，供 ZeroFlow 引擎的 `wave-execute` 节点直接解析展开：
   ```yaml
   schema: zeroflow-plan/v1
   summary: "简明执行摘要"
   tasks:
     - id: task-1
       title: "原子任务标题"
       depends_on: []
       inputs:
         scope: "crates/foo/src/bar.rs"
         acceptance: "关键测试通过且接口契约一致"
         verify_cmd: "cargo test -p foo"
   ```
4. **自检、登记与审批**：
   - 核对 Spec 覆盖率、并行文件冲突、类型一致性与最易出错的 5 类边界（Review Focus）；
   - 写入 `$ZF_STAGE_DIR/impl-plan.md` 并运行 `zf submit impl-plan --from "$ZF_STAGE_DIR/impl-plan.md"`；
   - 主动发起 `zf review request --artifact impl-plan`，获批后 `zf finish --output next --summary "<任务数与波次概览>"`。
   - 若发现上游设计存在不可绕过缺陷，运行 `zf finish --output error --summary "<需退回设计修正的原因>"`。

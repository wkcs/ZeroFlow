---
name: sp-architecture-design
description: 当进入技术方案设计阶段、需要将已确认的 PRD 转化为立足真实代码库的模块边界、数据模型、接口契约与风险验证方案时必须使用本技能。
---

# 架构与技术方案设计协议（Architecture Design）

## 核心铁律（Iron Law）

**技术方案中引用的每一个现有模块、文件路径、类型与接口都必须基于对真实代码库的核实，严禁凭空编造架构或跳过边界与失败模式设计。**

---

## 执行阶段

### 阶段 1：召回上游 PRD 与深度代码测绘
1. 调用 `zf flow status`、`zf node info` 与 `zf artifact recall --target clarify.prd --level full`（或按需分段召回），完整掌握需求范围与验收标准。
2. 测绘真实代码库（推荐按模块派发原生只读探索子代理并行调研）：
   - 现有分层架构、核心数据类型、持久化 Schema、IPC/API 边界与测试体系；
   - 本次改动将触及的精确文件清单与依赖方向。
3. 如发现 PRD 存在严重技术矛盾或不可实现的硬约束：
   - 若可通过工程取舍解决，调用 `zf ask` 请人类拍板；
   - 若 PRD 本身自相矛盾必须回到需求阶段重审，登记说明原因的 `tech-spec`（标注阻塞项）并通过 `zf node report --output error --summary "<PRD 冲突点>"` 退回上游。

### 阶段 2：高内聚、低耦合方案设计
围绕“清晰的职责边界 + 最小侵入性改动”完成设计：
1. **架构概述与方案对比**：简明说明选定方案及其相对备选方案的工程权衡；
2. **精确模块与文件边界**：列出拟新增/修改的每个文件、职责与对外接口签名，确保下游任务拆分可以按文件清晰切分、互不冲突；
3. **数据模型与状态迁移**：定义结构变更、数据库/配置兼容迁移策略、幂等性与并发一致性；
4. **接口与错误契约**：明确输入校验、错误码/异常类型与失败降级路径；
5. **安全边界与验证策略**：明确权限/沙箱边界，以及单元测试、集成测试与端到端回归测试矩阵（把每条 PRD 验收标准映射到具体测试策略）。

### 阶段 3：登记与上报
1. 核对模板（如 `builtins/templates/tech-spec.md`）的 `required_frontmatter` 与 `required_sections`；
2. 写入 `$ZF_STAGE_DIR/tech-spec.md`，调用 `zf artifact register --name tech-spec --from "$ZF_STAGE_DIR/tech-spec.md"`；
3. 调用 `zf artifact verify --target-node "$ZF_NODE_ID" --completeness-only` 自检齐全；
4. 调用 `zf node report --output next --summary "<架构方案核心决策与影响模块摘要>"` 回报编排 Agent。

---

## 借口反制表（Rationalization Prevention）

| 常见借口 | 反制事实 |
| --- | --- |
| “细节留给后面的 Developer 自己定吧” | 模糊的接口与文件边界会导致多个并发子任务互相打架或偏离 PRD，必须在设计期拍板契约。 |
| “顺手把周围老代码全重构一遍” | 严格遵守 YAGNI 与最小变更面原则，避免把无关重构塞进特性交付流。 |
| “不写失败路径和迁移策略也没关系” | 生产缺陷绝大多数出现在异常路径与旧数据兼容处，必须在 Tech Spec 显式覆盖。 |

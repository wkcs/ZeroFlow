---
name: sp-architecture-design
description: Use when turning an approved PRD into a concrete technical specification grounded in the real codebase.
---

# 架构与技术方案设计协议（Architecture Design）

## 铁律
**技术方案引用的每一个现有模块、文件路径、类型与接口都必须经真实代码库核实；严禁凭空编造结构或略过边界/失败模式设计。**

## 执行要点
1. **召回上游需求并测绘代码**：调用 `zf_context` 与 `zf_artifact_read` 完整读取上游 PRD，并行测绘真实代码库的现有分层、持久化 Schema、接口边界与测试体系。
2. **高内聚低耦合方案**：覆盖：
   - 架构选型与备选权衡；
   - **精确模块与文件边界**（列出拟新增/修改文件与对外签名，确保下游可无冲突并发拆单）；
   - 数据模型、兼容迁移、幂等性与并发一致性；
   - 接口与错误契约、安全红线及对应每条 PRD 验收标准的测试矩阵。
3. **处理上游冲突**：路线取舍走 `zf_ask`；若 PRD 本身存在不可实现的硬矛盾，登记说明冲突点的方案文档并通过 `zf_node_report(output="error")` 退回澄清。
4. **登记与汇报**：严格遵循 `zf_context` 声明的模板结构，经 `zf_artifact_register` 登记后调用 `zf_node_report`。

## 反借口表
| 借口 | 反制事实 |
| --- | --- |
| “接口细节留给下游 Developer 自己定” | 模糊边界会导致多个并发子任务互相冲突或偏离 PRD。 |
| “顺手把周围老代码全重构一遍” | 严格遵守 YAGNI 与最小变更面原则。 |
| “失败路径和旧数据迁移不用写” | 生产缺陷绝大多数出现在异常路径与兼容迁移处。 |

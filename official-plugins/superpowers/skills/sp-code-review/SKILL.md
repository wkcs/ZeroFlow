---
name: sp-code-review
description: 当独立审查代码补丁、验收修复提交或执行整分支终审质量核查时使用，严格执行规格符合度与代码质量两阶段只读审查
---

# 两阶段独立代码审查（`sp-code-review`）

## 原则
以**严格只读**与新鲜上下文独立核查补丁，绝不直接修改业务代码、索引或分支状态；不轻信实现者自述，所有结论必须基于真实 Diff 与代码证据。

## 两阶段审查流程
1. **阶段一：规格符合度（Spec Compliance）**
   - 通过 `zf read <upstream> --summary` 读取规格或任务目标，通过 `zf read <patch> --diff` 读取实际补丁；
   - 核查：是否有漏做需求？是否越界多做未要求的功能？是否偏离 WHEN/THEN 契约？
2. **阶段二：代码质量（Code Quality）**
   - 检查边界输入、错误处理、并发安全、资源释放、敏感信息泄漏、测试有效性（杜绝假断言）及与仓库约定一致性。

## 问题分级（每条必须附 `file:line` 证据）
- **Blocker / Critical**：规格违背、功能缺陷、安全漏洞、无效测试（必须打回修复，ZeroFlow 会将人工 Blocker 自动入账 `incidents`）；
- **Important**：显著边界缺口、脆弱实现、缺失关键测试；
- **Minor**：措辞或非阻塞优化建议（通过 `zf note --kind minor "<说明>"` 记录，勿因此卡死主流程）。

## 交付与收口
- 将两阶段审查报告写入 `$ZF_STAGE_DIR/review-report.md`，运行 `zf submit review-report --from "$ZF_STAGE_DIR/review-report.md"`；
- 存在 Critical / Important 问题 → `zf finish --output error --summary "<需返工的关键缺陷>"`；
- 审查通过 → `zf finish --output next --summary "<两阶段结论与 Minor 记账数>"`。

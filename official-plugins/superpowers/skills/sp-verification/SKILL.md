---
name: sp-verification
description: 当准备宣称测试通过、构建成功、缺陷修复、任务完成或提交整分支终审交付报告之前必须使用，强制执行新鲜命令证据先行
---

# 证据先行与安全交付（`sp-verification`）

## 核心铁律
**没有本轮新鲜执行的完整命令输出与退出码，严禁宣称“已通过 / 已修复 / 已完成”。**

## 执行清单
1. **新鲜验证**：亲自运行与变更范围匹配的完整测试、类型检查与构建命令，阅读完整退出码与关键通过/失败统计。
2. **被动证据与门禁对齐**：确认没有遗留未验证的源码改动（避免 `post_mutation_checks_run: false`）；若上游交付件发生改版，重新跑受影响验证以解除 `stale`。
3. **工作树清洁核查**：检查 `git status`，确保没有未登记的临时草稿或误建的 `docs/superpowers/` / `.superpowers/` 目录。
4. **整分支安全交付（终审节点）**：
   - 汇总本流程中的自主裁决与延后次要项；
   - 呈报 3 个安全交付选项（合入本地目标分支 / 推送并创建 PR / 保留现状稍后处理）；未经人类明确确认严禁执行 `git push` 或删除分支；
   - 写入 `$ZF_STAGE_DIR/finish-report.md`，运行 `zf submit finish-report --from "$ZF_STAGE_DIR/finish-report.md"` 并发起 `zf review request --artifact finish-report`；
   - 获批后运行 `zf finish --output next --summary "<命令 + 退出码 + 交付建议>"`。

---
name: sp-debugging
description: 当排查报错、回归失败、偶发故障或定位缺陷根因时使用，严格执行先调查证据再提出可证伪假设的四阶段方法论
---

# 四阶段系统化调试（`sp-debugging`）

## 铁律
**NO FIXES WITHOUT ROOT CAUSE INVESTIGATION FIRST.**
（在完成前 3 阶段并锁定有证据支撑的唯一根因前，严禁任何猜测性修复。）

## 角色边界说明
- **诊断节点（`debug-diagnose`）**：严格只读，**只执行 Phase 1–3**，产出包含可证伪根因假设与证据链的 `root-cause` 报告和 Handoff；**禁止**直接修改业务代码。
- **修复节点（`bugfix-cycle/fix-implement`）**：消费上游 `root-cause` 报告，执行 Phase 4（配合 `sp-tdd` 先写失败回归测试再最小修复）。

## 四阶段流程
1. **Phase 1 根因调查**：完整阅读报错与栈追踪；稳定复现问题；沿数据流逆向追踪到坏值源头（参阅 `root-cause-tracing.md` 与 `condition-based-waiting.md`）。测试串扰时可运行 `bash "<Skill Directory>/find-polluter.sh"` 定位污染源。
2. **Phase 2 模式对比**：对照仓库中正常工作的同类实现，逐项列出所有前提与行为差异。
3. **Phase 3 单一可证伪假设**：提出唯一核心假设并用最小只读手段验证；连续 3 次假设被证伪时应停止试探，怀疑架构前提并上报。
4. **Phase 4 回归测试与防御（由修复节点执行）**：先写失败回归测试再做最小修复，按需参阅 `defense-in-depth.md` 增加边界防护。

## 交付与收口（诊断节点）
- 写入 `$ZF_STAGE_DIR/root-cause.md`，运行 `zf submit root-cause --from "$ZF_STAGE_DIR/root-cause.md"`；
- 运行 `zf finish --output next --summary "<根因结论 + 复现证据>"`；无法复现或存重大架构争议时走 `--output error`。

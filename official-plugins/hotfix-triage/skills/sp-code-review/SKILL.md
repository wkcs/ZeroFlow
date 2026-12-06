---
name: sp-code-review
description: Use when reviewing implemented code changes or bug fix patches before approving progression or requesting rework.
---

# 两阶段代码审查协议（Code Review）

## 铁律
1. **先审 Spec 合规，再审代码质量**：未满足需求/根因规格的代码，写得再漂亮也必须退回。
2. **禁止敷衍式“看起来不错”**：必须核查真实 Diff 并运行新鲜验证命令。
3. **严禁放行 Critical / Important 缺陷**：存在阻断或重要问题必须走 `zf_node_report(output="error")` 退回编码节点。

## 两阶段审查
1. **拉取上下文**：调 `zf_context` 与 `zf_artifact_read` 获取上游规格（或根因报告）与待审代码 PatchSet（可派发独立上下文原生子代理盲审交叉复核）。
2. **阶段一 · Spec 合规**：核对是否完整覆盖需求/修复点、边界与错误处理、是否包含有效 TDD 自动化测试、有无越界副改动。
3. **阶段二 · 代码质量与安全**：核对并发/空值/资源泄漏/错误吞咽、安全红线（密钥/注入/越权）、可维护性，并亲自跑最新测试与 Lint/Clippy。
4. **严重度分级与报告**：
   - **Critical / Important**（缺核心需求、测试失败、安全/并发漏洞、违背契约）→ **必须 `output="error"`**；
   - **Minor**（可读性润色）→ 记录于报告，可走 `output="next"`；
   - 按 `zf_context` 声明模板填写报告（含 `passed: true/false`、精确到 `文件:行号` 及真实命令输出），经 `zf_artifact_register` 登记后调用 `zf_node_report`。

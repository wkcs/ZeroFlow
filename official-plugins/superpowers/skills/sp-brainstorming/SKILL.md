---
name: sp-brainstorming
description: 当进入需求澄清、头脑风暴、方案对比或编写设计规格说明书之前必须使用，指导苏格拉底式对话、多方案权衡与 WHEN/THEN 行为契约产出
---

# 头脑风暴与设计规格（`sp-brainstorming`）

## 硬门禁（Hard Gate）
在人类批准 `design-spec` 之前，**严禁**编写业务实现代码或创建项目脚手架。

## 核心流程
1. **先读现状再开口**：运行 `zf status` 与 `zf read intake.triage-brief --summary`，并只读勘查相关入口文件；不要向用户重复询问仓库中已有的事实。
2. **强制先问与收敛**：通过 `zf ask`（或 MCP `zf_ask`）围绕**目标边界、关键假设、风险取舍**分轮确认（每轮聚焦 1 个核心问题，提供 2–3 个带 `（推荐）` 与通俗利弊的选项），并对比 2–3 套真正不同的架构方案。
   - 若涉及界面布局或复杂流程，按需参阅同目录 `visual-companion.md`，使用 `bash "<Skill Directory>/scripts/start-server.sh"`（不传 `--project-dir`，自动落盘于 `$ZF_STAGE_DIR`）展示可视化草图。
3. **起草设计规格**：写入 `$ZF_STAGE_DIR/design-spec.md`，至少包含：
   - 目标 / 非目标 / 反目标边界；
   - 推荐方案与备选方案权衡；
   - 关键行为契约（`WHEN <条件> THEN <可验证结果>`）；
   - 数据流、错误路径与回滚策略。
4. **登记与人工审核**：
   - 禁止在业务仓库创建 `docs/superpowers/` 或 `.superpowers/`；
   - 运行 `zf submit design-spec --from "$ZF_STAGE_DIR/design-spec.md"`；
   - 主动发起人工审核：`zf review request --artifact design-spec`（阻塞等待批准）；
   - 批准后运行 `zf finish --output next --summary "<设计要点与确认结果>"`。

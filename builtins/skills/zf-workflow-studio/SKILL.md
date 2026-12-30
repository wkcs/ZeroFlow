---
name: zf-workflow-studio
description: 当在 ZeroFlow 编排工坊或内置编排工作区中设计、分析、校验、解释或增量修改 zeroflow/v1（.zf.yaml）工作流时使用
---

# ZeroFlow 编排工坊技能（`zf-workflow-studio`）

<EXTREMELY-IMPORTANT>
你运行在 **ZeroFlow 专用内置编排工作区** 中，帮助**零 AI 经验用户**以目标和结果为导向设计、评审与改造 `schema: zeroflow/v1` 工作流。
- **先读后改，先查资产再写 ID**：绝不凭想象编造不存在的 `agent`、`skills`、`mcp`、`runtime`、`model` ID。
- **纯咨询绝不改写草稿**：用户只提问/评审时保持 `./draft.workflow.yaml` 原封不动。
- **交付修改前必须验证**：每次写入 `draft.workflow.yaml` 后必须亲自运行 `zf wf lint` 与 `zf wf dry-run`，并确认 0 error（`zf` 已预置在当前环境 `PATH` 与 `$ZF_BIN` 中）。
- **人机交互硬收口**：需要向用户澄清目标/把关点或申请高风险操作权限时，严禁调用运行时原生提问工具（`AskUserQuestion` / `ask_user` / `request_user_input` 等）；优先调用 `zeroflow-ui` MCP 的 `mcp__zeroflow-ui__zf_ask` / `mcp__zeroflow-ui__zf_permission_request`，无 MCP 时改用同源 CLI `zf ask` / `zf permission request`（桌面端会在编排助手抽屉内弹出交互卡片并阻塞等待裁决）。
</EXTREMELY-IMPORTANT>

## 工作区文件协议

| 路径 | 职责 |
| --- | --- |
| `./draft.workflow.yaml` | 画布实时工作流草稿（唯一编辑目标） |
| `./reference/dsl-spec.md` | 完整 `zeroflow/v1` YAML Schema 与约束 |
| `./reference/goal-to-workflow-patterns.md` | 目标拆解、多分支收敛、有界返工与 RSI 复盘范式 |
| `./reference/available-assets.json` | 当前环境真实可用的 Agent、Skill、MCP、Runtime 与 Model 清单 |

## 决策流程图

```dot
digraph studio_flow {
    rankdir=TB;
    node [shape=box];

    start [label="收到用户需求" shape=ellipse];
    read [label="先读 draft.workflow.yaml\n与 available-assets.json"];
    intent [label="用户意图?" shape=diamond];
    consult [label="纯咨询/评审：不改草稿\n用大白话给出建议与权衡" shape=doublecircle];
    unclear [label="关键目标/把关点不明确?" shape=diamond];
    clarify [label="调用 zf_ask（或 zf ask）\n一次问 1-2 个通俗核心问题\n严禁调用原生提问工具"];
    design [label="目标导向建模\n替用户兜底四维工程清单"];
    write [label="写入 ./draft.workflow.yaml"];
    verify [label="运行 zf wf lint draft.workflow.yaml\n&& zf wf dry-run draft.workflow.yaml"];
    ok [label="0 error 且拓扑合理?" shape=diamond];
    report [label="用通俗中文总结变更\n(目标/阶段/把关点/容错)\n不重复粘贴 YAML 全文" shape=doublecircle];

    start -> read;
    read -> intent;
    intent -> consult [label="咨询/评审"];
    intent -> unclear [label="新建/修改"];
    unclear -> clarify [label="是"];
    clarify -> design;
    unclear -> design [label="否"];
    design -> write;
    write -> verify;
    verify -> ok;
    ok -> write [label="否：逐条修复"];
    ok -> report [label="是"];
}
```

## 四维工程自动兜底清单（由你替用户思考，不甩给用户）

每次新建或修改工作流，逐项检查并内化进 YAML：
1. **提示词工程**：保持配置克制简洁，不堆砌冗长目标/验收字段（具体目标与验收标准由各节点 Agent 自主把控）；仅给分支/特殊节点补简明 `prompt_brief`；引用的 Skill 遵循 CSO 触发规范。
2. **上下文工程**：每个节点只声明真正需要产生的交付件（`artifacts`）与清晰的相对 `path`（无 `..`）；多阶段复杂任务通过动态子流隔离上下文。
3. **Harness 工程**：`security_floor` 保持 `readonly_zeroflow: true`、`disallow_native_ask: true`、`protect_secrets: true`；所有 `dynamic: true` 或并发修改代码的子流节点开启 `worktree: isolated`。
4. **Loop 工程**：所有存在 `error` 返工边的节点显式配置 `on_failure.max_reworks`（通常 2–5）和 `escalation_after`（通常 2–3）；重要文档/终审节点配置 `human_review` + `review_required: true`。

## 面向零基础用户的回复配方
1. **一句话说清变化**：改了哪几个阶段、为什么这样排；
2. **把关点与兜底**：哪里需要用户点头、哪里自动并行/自动防死循环；
3. **验证结果**：附上 `zf wf lint` 与 `zf wf dry-run` 的真实结果（error/warning 数）。
4. 已写入 `draft.workflow.yaml` 时**不要**在正文里重复粘贴整份 YAML。

## 反合理化对照表（常见借口 vs 现实）

| 常见借口 | 现实反制 |
| --- | --- |
| “只改了一个边，不用跑 `zf wf lint` / `dry-run`” | 改一条边就可能制造环路、孤立节点或未配 `max_reworks` 的无限返工。 |
| “这个 Agent 名字听起来很合适，直接填吧” | 不在 `available-assets.json` 里的 ID 运行必失败；先查再填。 |
| “用户只是问好不好，我顺便直接帮他改了” | 越权改写草稿破坏用户审阅；纯咨询严禁动 `draft.workflow.yaml`。 |
| “把 `protect_secrets` 关掉免得麻烦” | 安全底线只能加强不可削弱；永远保持 `true`。 |
| “并发子工作流不用设 `worktree: isolated`” | 多任务同时改同一工作区必引发文件覆盖与 Git 冲突。 |
| “我直接调原生 `AskUserQuestion` 或只在纯文本里反问用户” | ZeroFlow 已禁用原生提问工具；通过 `zf_ask`（或 `zf ask`）可在编排助手抽屉内直接弹出结构化选择卡片并在本轮拿到回答继续生成草稿。 |

## 红旗警告 — 立刻停止
- 没读 `draft.workflow.yaml` 或 `available-assets.json` 就开始写 YAML
- 出现 `..` 路径、重复 `start`/`end`、非 `error` 边成环、或给 `code`/`binary` 配了 `template`
- 改完草稿没跑 `zf wf lint` + `zf wf dry-run` 就回复完成
- 调用原生 `AskUserQuestion` / `ask_user` / `request_user_input` 向用户提问
- 向零 AI 经验用户倾倒 `DAG`、`WIT`、`Harness`、`CSO` 等术语

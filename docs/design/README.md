# ZeroFlow 架构设计文档集

本目录是 **ZeroFlow** 通用 AI 动态工作流工作台的完整系统架构与详细工程规范（v5.0 方案 A 修订版），代码库位于当前仓库根目录，底层能力插件微内核复用同级项目 ZeroPluginFW (`zpf`)。

---

## 1. 核心设计原则

1. **确定性引擎与智能编排双核分离（Deterministic Engine + Semantic Orchestrator）**
   状态机流转、启动自动初始化 `start`、DAG 拓扑调度、并发锁、环检测、Worktree 隔离、版本快照、客观交付件检查与统计埋点必须 100% 由 Rust 引擎确定性执行；统一编排 Agent（`zf.core/orchestrator`）专注与人对话、上下文提炼、审阅完成交付件并自主决策路由，工具绝不代替 Agent 做语义或业务决策。
2. **CLI 优先编排 + 极简 3 工具 UI MCP + 领域能力全量插件化（[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)、[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md)）**
   ZeroFlow Core 移除旧版 14 工具内置 `zeroflow-core` MCP（`zf mcp`），编排设计期（`zf wf *`）、运行调度、交付件管理与节点完成检查 **100% 走 `zf` CLI**；仅针对强 UI 人机阻塞交互保留极简 3 工具 **`zeroflow-ui` MCP（`zf ui-mcp`：`zf_ask` / `zf_review_request` / `zf_permission_request`）** 并保留同源 CLI 兜底与第三方外部 MCP 挂载能力。内置 3 个基础 Agent、3 个核心 Skill 与 4 个原生实时 Hook；领域工作流、领域 Agent、方法论 Skill 与模板均随自包含 `.zfw` 工作流插件包提供。
3. **目标与交付件闭环 + 自定义 Agent 契约自动追加（[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md)）**
   工作流与节点具备一等 `goal` / `acceptance_criteria` / `human_review` 契约；人工审核由 Agent 主动发起并固化绑定 `version+blake3` 的不可变审核交付件；节点完成由 Agent 主动触发 `zf node finish`（工作流节点递归核验全部非 `skipped` 子节点），通过后由 CLI 直接生成标准「节点完成交付件」（`.zf-completion.md/.json`）交上级编排决策。执行任意自定义 Agent 时，自动在系统提示词末尾追加 `<zeroflow_node_contract>`。
4. **宿主真相金库 + 工作区只读镜像（Host Truth Vault + Read-Only Mirror，[ADR-005](../adr/ADR-005-zeroflow目录只读防护机制.md)）**
   SQLite WAL、不可变 `.versions/` 与 `events.jsonl` 存放在宿主私有数据目录 `$ZF_HOME/vaults/`；工作区 `$WORKSPACE/.zeroflow/` 仅作单向物化镜像，叠加 `zf hook pre-tool` 原生实时拦截（含 `allow_shell=false` 时的 `zf-only` 词法白名单）与 BLAKE3 完整性校验。
5. **原生 Ask 硬收口，节点内默认放开原生 Subagent（[ADR-007](../adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）**
   所有人类提问（类 Claude Code 极简模型）、权限申请与产物评审（支持 Markdown 渲染、全站 `highlight.js` 代码高亮与原文内联 Gerrit 批注）100% 收口至审批中心，采用 15s progress 心跳保活 + 无限阻塞等待人类裁决 + 裁决唤醒（[ADR-006](../adr/ADR-006-长时审批挂起与会话恢复机制.md)）；节点内默认允许按需使用 Runtime 原生子代理。
6. **零端口面与画布/源码双向同源（Zero Port Surface & Visual-Source Round-Trip）**
   不监听任何 TCP/UDP 端口；桌面端走 Tauri IPC，子进程走绑定当前用户权限（SID DACL / `0600`）的本地 IPC；工作流逻辑以递归 `Workflow / Node` 模型保存在 `.zf.yaml`，画布坐标隔离在 `.zf.layout.json`。

---

## 2. 章节索引

| 章节 | 文档 | 覆盖范围 |
| --- | --- | --- |
| 00 | [总体架构与方案选型](00-总体架构与方案选型.md) | 产品边界、双层插件体系、四大支柱、技术选型与多工作空间并发拓扑 |
| 01 | [动态工作流编排语言 DSL](01-动态工作流编排语言DSL.md) | 递归 `Workflow/Node` `.zf.yaml` 规范、核心必启继承、动态裂化三大原语与插件资产解析 |
| 02 | [交付件系统与 `.zeroflow` 空间规范](02-交付件系统与zeroflow空间规范.md) | 宿主真相金库 + 工作区单向镜像、三类交付件、防篡改防线与 `README/RESUME` 物化 |
| 03 | [编排引擎与双核调度模型](03-编排引擎与双核调度模型.md) | 双核交互时序、两层状态机、子流收敛协议、真实 Worktree 生命周期与事件流消费 |
| 04 | [多 Runtime 派发与隔离架构](04-多Runtime派发与隔离架构.md) | 诚实分级 Runtime 矩阵（Tier 1 / Tier 2）、`execenv` 装配与原生 `zf hook` 注入 |
| 05 | [核心内置 Agent、Skills、CLI、极简 UI MCP 与 Hook 规范](05-基础Agent与Skills-CLI-Hook规范.md) | v5.0 方案 A：3 内置 Agent、3 核心 Skill、自定义 Agent 契约追加、双域 `zf` CLI、极简 3 工具 `zeroflow-ui` MCP 与 `zf-only` 实时 Hook |
| 06 | [审批中心与 Gerrit 风格产物评审](06-审批中心与Gerrit风格产物评审.md) | v5.0：类 Claude Code 极简提问 `<AskQuestionPanel>`、人工审核交付件与防偷换绑定、全站高亮与 `<GerritArtifactReviewer>` 原文内联批注 |
| 07 | [ZeroPluginFW 插件扩展与契约集](07-ZeroPluginFW插件扩展与契约集.md) | ZPF 混合加载、6 组 WIT 契约、`zf hook` 实时调用链与安全原语 |
| 08 | [工作台 UI 与工作流插件市场设计](08-工作台UI与工作流市场设计.md) | Tauri IPC 边界、四大工作台视图、`.zfw` 自包含工作流插件包与持久化快照架构 |
| 09 | [安全模型、工程结构与演进路线图](09-安全模型与工程路线图.md) | 威胁与纵深防御矩阵、极简核心 + 官方插件目录结构、v3.0 P0→P2 重构路线图与测试金字塔 |
| 10 | [v4.0 工作台交互与动态编排重构总规格](10-v4工作台交互与动态编排重构总规格.md) | v4.0 7 项核心决策基线、Canvas-First 活体动态工作流、三层配置体系与 M1→M4 工程实施计划 |
| 11 | [v5.0 CLI 优先编排与目标交付件闭环总设计](11-v5-CLI优先编排与目标交付件闭环总设计.md) | v5.0 方案 A 总体架构、11 项需求映射、`zf wf *` 编排 CLI、`zf node finish` 递归校验与完成交付件、Phase 1→4 路线图 |
| 12 | [v6.0 四维工程优化：Superpowers 工作流与 RSI 自进化架构](12-v6-四维工程优化-Superpowers工作流与RSI自进化架构.md) | 官方 Superpowers 插件包、7 维 RSI 复盘与正则化提案闭环 |
| 13 | [编排控制面审计报告与整改方案](13-编排控制面审计报告与整改方案.md) | 7 层 32 个提示词注入点全景、9 个底层功能性缺陷、三类现象根因链、三层契约整改策略与提示词模板化设计 |
| 14 | [v7.0 通用控制面重构与五维工程架构](14-v7-通用控制面重构与五维工程架构.md) | 领域无关通用控制面重构：统一交付件血缘脊柱、三档编排与 Wave/活图、`minijinja` 整页模板、CapabilityProfile 与四层晚绑定门禁、黑匣子可维可测与真闭环 RSI、极简 CLI 与 Superpowers 去壳留魂参考案例 |
| 15 | [v8.0 Bot 助手底座、`zf daemon` 无头常驻与全双工 IM 群聊架构](15-v8-Bot助手底座与全双工IM群聊架构.md) | 能力底座不定义 Bot、单例无头 `zf daemon`（零端口面）、复用 BYOS Runtime 插件、多飞书机器人 `zeroflow:channel@1.0.0` 契约、`CollaborationRoom` 双向桥接与全局去重、行动项与 CLI 管理规范 |
| 16 | [v9.0 全栈开放插件框架与 ZPF v2 融合架构](16-v9-全栈开放插件框架与ZPF-v2融合架构.md) | 基于 ZPF v2 `EmbeddedKernel` 的多语言插件体系、严格/宽松双安全模式、npm/Cargo/GitHub 直装、`zeroflow:host@1.0.0`、5 大动态扩展点（Tool 汇聚受控 MCP 赋能全 Runtime）、L1+L2 桌面端 UI 扩展插槽与 AI 插件工坊 |

关联架构决策记录见 [`docs/adr/`](../adr/README.md)（ADR-001 ~ ADR-012）。

---

## 3. 总体分层架构

```mermaid
flowchart TB
    subgraph Surface["表现层 (Tauri v2 + React/TS)"]
        UI_Board["看板大盘"]
        UI_Flow["流详情 & 编排对话"]
        UI_Approve["审批中心 & Gerrit Review"]
        UI_Studio["递归画布编排 & 插件市场"]
    end

    subgraph Control["ZeroFlow Core (Pure Rust + SQLite WAL)"]
        C_Orch["双核编排层 (DAG Engine + zf.core/orchestrator)"]
        C_Vault["Host Truth Vault ($ZF_HOME/vaults/) -> .zeroflow/ 镜像"]
        C_Approval["Approval Hub (阻塞等待 / 裁决唤醒 / PatchSet)"]
        C_Pkg["Workflow Plugin Manager (.zfw 持久化 & package_root 快照)"]
        C_IPC["本地受权 IPC 网关 (SID DACL Pipe / 0600 UDS)"]
    end

    subgraph PluginKernel["能力插件微内核 (ZeroPluginFW)"]
        ZPF_K["zpf-kernel (注册表 / own<T> 租约 / Metadata.origin / .zpk 验签)"]
    end

    subgraph Extensions["底层能力插件 & 上层工作流插件"]
        E_RT["zeroflow:runtime (Tier1: Claude/Codex | Tier2: OpenCode/Cursor)"]
        E_EXT["hook / checker / vcs (Worktree) / market / notifier"]
        E_ZFW["工作流插件包 (.zfw): 领域 Agent / Skill / Template / Workflow"]
    end

    Surface <-->|"Typed Tauri Commands & 120Hz Events"| Control
    Control <-->|"WIT Contract Calls"| PluginKernel
    PluginKernel --> E_RT
    PluginKernel --> E_EXT
    C_Pkg --> E_ZFW
    E_RT -.->|"zf CLI 主干 / zf ui-mcp (3 工具) / zf hook (含 zf-only) + ZF_RUN_TOKEN"| C_IPC
```

---

## 4. 术语表

| 术语 | 英文 | 定义 |
| --- | --- | --- |
| 工作空间 | Workspace | 在 ZeroFlow 中注册并绑定一个本地项目目录的顶层协作单元 |
| 工作流插件包 | Workflow Plugin (`.zfw`) | 自包含签名归档，携带 `zfw.toml`、`workflow.zf.yaml` 及配套领域 `agents/`、`skills/`、`templates/`、`mcp/`、`hooks/` |
| 工作流实例 | Flow Run | 某工作流插件在工作空间中的一次具体运行，锁定 `package_root` 快照与独立宿主真相目录 |
| 节点 | Node | 工作流的统一递归编排单元，分 `start` / `task` / `workflow` / `end` 四类；`task` 与 `workflow` 均支持 `dynamic: true` 裂化 |
| 宿主真相金库 | Host Truth Vault | 位于 `$ZF_HOME/vaults/` 的唯一真相存储；工作区 `$WORKSPACE/.zeroflow/` 为其单向只读物化镜像 |
| 交付件 | Artifact / Deliverable | 节点声明的产物，类型严格限定为 `markdown`、`code` 或 `binary` |
| 统一编排 Agent | Orchestrator Agent (`zf.core/orchestrator`) | ZeroFlow Core 内置编排角色，按 Token `scope` 自动切换顶层总编排与子工作流编排职责 |
| 通用执行 Agent | Worker Agent (`zf.core/worker`) | ZeroFlow Core 内置极简兜底执行角色，供未绑定领域 Agent 的节点使用 |
| 运行时 | Agent Runtime | 实现 `zeroflow:runtime` 契约的插件，分 Tier 1 / Tier 2 诚实声明真实能力 |
| 补丁集 | PatchSet | 每次 `zf artifact register` 为 `markdown` 或 `code` 生成的不可变版本 `v1, v2, ...` |
| 节点完成交付件 | Node Completion Deliverable | 节点 Agent 或子工作流编排调用 `zf node finish` 且通过客观检查后，由 CLI 直接生成的 `.zf-completion.md` 与 `.zf-completion.json`（含目标、总结、交付件清单、审核记录、检查报告与所选出口） |
| 人工审核交付件 | Human Review Deliverable | 人类提交 `ArtifactReview` 裁决后固化的不可变文档 `.zf-reviews/<artifact>.review.v<ver>.r<round>.md`，绑定被审交付件 `version` 与 `blake3`，更新版本后旧审核件自动失效（`stale`） |
| `zeroflow-ui` 极简 MCP | UI Interaction MCP (`zf ui-mcp`) | 仅暴露 `zf_ask`、`zf_review_request`、`zf_permission_request` 3 个全员通用强 UI 阻塞交互工具的薄 MCP 层（无角色裁剪，带 15s progress 保活心跳，同源保留 CLI 兜底） |
| 作用域令牌 | Run Token (`ZF_RUN_TOKEN`) | 绑定活跃 `agent_run_id` 生命周期的本地 IPC 令牌，控制角色权限与作用域边界 |
| Bot（助手） | Bot | 位于工作流之上的长期常驻可组合代理实体；ZeroFlow 只提供能力原语（记忆、工作模式、权限、绑定），不预定义写死 Bot 角色 |
| 协作群聊 | CollaborationRoom | 以本地为真相源的多人 + 多 Bot 协同空间，含共享黑板、防循环委托调度，可双向桥接外部飞书群 |
| 行动项 | ActionItem | 跨会话/跨工作流/跨群聊持久化跟踪的一等承诺与待办实体，支持事件自动消项与 Heartbeat 周期催办 |
| 无头守护进程 | `zf daemon` | 独家持有 `WorkbenchBackend`、Bot 引擎与 IM 长连接的单例常驻进程，通过用户级本地 IPC 服务桌面端、CLI 与 SSH |
| 全双工通道插件 | `zeroflow:channel@1.0.0` | 支持长连接、交互卡片回调、查人、建群与多机器人同群管理的可插拔 IM 通道 ZPF 契约 |

---

## 5. 文档规范约定

- 本设计文档集中的 **“必须（MUST）” / “禁止（MUST NOT）” / “应当（SHOULD）” / “可以（MAY）”** 遵循 RFC 2119 语义。
- 所有安全能力与 Runtime 支持级别均坚持“实现什么、声明什么”的诚实工程原则，严禁文档承诺超出真实代码机制的能力。

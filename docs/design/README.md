# ZeroFlow 架构设计文档集

本目录是 **ZeroFlow** 通用 AI 动态工作流工作台的完整系统架构与详细工程规范（v3 修订版），代码库位于 `e:\projects\Zero\ZeroFlow`，底层能力插件微内核复用同级项目 [ZeroPluginFW (`zpf`)](../../../ZeroPluginFW/README.md)。

---

## 1. 核心设计原则

1. **确定性引擎与智能编排双核分离（Deterministic Engine + Semantic Orchestrator）**
   状态机流转、启动自动初始化 `start`、DAG 拓扑调度、并发锁、环检测、Worktree 隔离、版本快照与统计埋点必须 100% 由 Rust 引擎确定性执行；统一编排 Agent（`zf.core/orchestrator`）专注与人对话、上下文提炼与监督路由，绝不把状态机可靠性托付给 LLM 记忆。
2. **极简内置核心，领域能力全量插件化（Minimal Core + Workflow Plugins，[ADR-009](../adr/ADR-009-极简内置核心与工作流插件资产边界.md)）**
   ZeroFlow Core 只内置支撑运行与编排的最基础能力（`zeroflow-core` MCP、`zf hook` 原生实时钩子、`zf-core` / `zf-orchestrator` 极简核心 Skill、`zf.core/orchestrator` 与 `zf.core/worker` 基础 Agent），且内置 MCP、核心 Skill 与强制 Hook 对**所有 Agent 自动默认启用**；一切领域工作流、领域 Agent、方法论 Skill 与模板均随自包含 `.zfw` 工作流插件包提供。
3. **宿主真相金库 + 工作区只读镜像（Host Truth Vault + Read-Only Mirror，[ADR-005](../adr/ADR-005-zeroflow目录只读防护机制.md)）**
   SQLite WAL、不可变 `.versions/` 与 `events.jsonl` 存放在宿主私有数据目录 `$ZF_HOME/vaults/`；工作区 `$WORKSPACE/.zeroflow/` 仅作单向物化镜像，叠加 `zf hook pre-tool` 原生实时拦截与 BLAKE3 完整性校验。
4. **原生 Ask 硬收口，节点内默认放开原生 Subagent（[ADR-007](../adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）**
   所有人类提问、权限申请与产物评审 100% 走审批中心（保活热等待 + 超窗优雅挂起自动唤醒，[ADR-006](../adr/ADR-006-长时审批挂起与会话恢复机制.md)）；节点内默认允许按需使用 Runtime 原生子代理提升工程质量，并诚实分级声明各 Runtime 能力。
5. **渐进披露与最小正交工具集（Progressive Disclosure & Orthogonal Tools）**
   深度吸收 `obra/superpowers` 工程机制：Skill 分 L0 轻量常驻（经 `SessionStart` 钩子保活）与 L1 按需渐进披露，单一真相源杜绝重复膨胀；MCP 按 Token 角色动态裁剪工具集（共 14 个正交工具，`executor` 仅见 6 个），附严格完整 JSON Schema 并与 `zf` CLI 1:1 对齐。
6. **零端口面与画布/源码双向同源（Zero Port Surface & Visual-Source Round-Trip）**
   不监听任何 TCP/UDP 端口；桌面端走 Tauri IPC，子进程走绑定当前用户权限（SID DACL / `0600`）的本地 IPC；工作流逻辑以递归 `Workflow / Node` 模型保存在 `.zf.yaml`，画布坐标隔离在 `.zf.layout.json`。

---

## 2. 章节索引

| 章节 | 文档 | 覆盖范围 |
| --- | --- | --- |
| 00 | [总体架构与方案选型](00-总体架构与方案选型.md) | 产品边界、双层插件体系、四大支柱、技术选型与多工作空间并发拓扑 |
| 01 | [动态工作流编排语言 DSL](01-动态工作流编排语言DSL.md) | 递归 `Workflow/Node` `.zf.yaml` 规范、核心必启继承、动态裂化三大原语与插件资产解析 |
| 02 | [交付件系统与 `.zeroflow` 空间规范](02-交付件系统与zeroflow空间规范.md) | 宿主真相金库 + 工作区单向镜像、三类交付件、防篡改防线与 `README/RESUME` 物化 |
| 03 | [编排引擎与双核调度模型](03-编排引擎与双核调度模型.md) | 双核交互时序、两层状态机、子流收敛协议、真实 Worktree 生命周期与作用域看门狗 |
| 04 | [多 Runtime 派发与隔离架构](04-多Runtime派发与隔离架构.md) | 诚实分级 Runtime 矩阵（Tier 1 / Tier 2）、`execenv` 装配与原生 `zf hook` 注入 |
| 05 | [核心内置 Agent、Skills、MCP、CLI 与 Hook 规范](05-基础Agent与Skills-CLI-Hook规范.md) | 内置核心 vs 插件边界、2 基础 Agent、Superpowers 渐进披露 Skills、14 正交 MCP/CLI 工具与原生实时 Hook |
| 06 | [审批中心与 Gerrit 风格产物评审](06-审批中心与Gerrit风格产物评审.md) | 保活热等待 + 超窗优雅挂起唤醒、问答/权限/PlanGate、PatchSet Diff 与行级批注 |
| 07 | [ZeroPluginFW 插件扩展与契约集](07-ZeroPluginFW插件扩展与契约集.md) | ZPF 混合加载、6 组 WIT 契约、`zf hook` 实时调用链与安全原语 |
| 08 | [工作台 UI 与工作流插件市场设计](08-工作台UI与工作流市场设计.md) | Tauri IPC 边界、四大工作台视图、`.zfw` 自包含工作流插件包与持久化快照架构 |
| 09 | [安全模型、工程结构与演进路线图](09-安全模型与工程路线图.md) | 威胁与纵深防御矩阵、极简核心 + 官方插件目录结构、v3.0 P0→P2 重构路线图与测试金字塔 |
| 10 | [v4.0 工作台交互与动态编排重构总规格](10-v4工作台交互与动态编排重构总规格.md) | v4.0 7 项核心决策基线、Canvas-First 活体动态工作流、三层配置体系与 M1→M4 工程实施计划 |

关联架构决策记录见 [`docs/adr/`](../adr/README.md)（ADR-001 ~ ADR-009）。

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
        C_Approval["Approval Hub (保活热等待 / 挂起唤醒 / PatchSet)"]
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
    E_RT -.->|"zf mcp (角色裁剪) / zf hook (原生实时拦截) + ZF_RUN_TOKEN"| C_IPC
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
| 补丁集 | PatchSet | 每次 `zf_artifact_register` 为 `markdown` 或 `code` 生成的不可变版本 `v1, v2, ...` |
| 作用域令牌 | Run Token (`ZF_RUN_TOKEN`) | 绑定活跃 `agent_run_id` 生命周期的本地 IPC 令牌，控制角色权限与 MCP 工具裁剪 |

---

## 5. 文档规范约定

- 本设计文档集中的 **“必须（MUST）” / “禁止（MUST NOT）” / “应当（SHOULD）” / “可以（MAY）”** 遵循 RFC 2119 语义。
- 所有安全能力与 Runtime 支持级别均坚持“实现什么、声明什么”的诚实工程原则，严禁文档承诺超出真实代码机制的能力。

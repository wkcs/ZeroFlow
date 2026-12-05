# ZeroFlow 架构设计文档集

本目录是 **ZeroFlow** 动态工作流工作台的完整系统架构与详细工程规范，代码库位于 `e:\projects\Zero\ZeroFlow`，底层插件微内核直接复用同级项目 [ZeroPluginFW (`zpf`)](../../../ZeroPluginFW/README.md)。

---

## 1. 核心设计原则

1. **确定性引擎与智能编排双核分离（Deterministic Engine + Semantic Orchestrator）**
   状态机流转、拓扑调度、并发锁、环检测、版本快照与统计埋点必须 100% 由 Rust 引擎确定性执行；编排 Agent 专注于面向人类的对话、上下文提炼与语义裁决，绝不把状态机可靠性托付给 LLM 记忆。
2. **交付物即一等公民且只读受控（Artifacts First & Read-Only Vault）**
   工作流产出的 `markdown`、`code`、`binary` 交付件统一收口到工作空间 `.zeroflow/` 金库。`.zeroflow/` 对所有 AI 进程严格只读，唯一写入通道是通过本地 IPC 与作用域令牌向宿主发起 `zf artifact register`。
3. **动态可约束、静态可预览（Bounded Dynamism）**
   动态工作流通过 `dynamic_dag` 容器节点与受 Schema 校验的 Plan 交付件实现受控展开，兼顾“上游决定下游节点数量与依赖”的灵活性和“最大节点数、最大并发、无环性、展开前人工门禁”的工程可控性。
4. **控制权统一收口（Unified Control Plane）**
   ZeroFlow 自主管理所有 Agent 的派发、模型/Runtime 路由、上下文传递与人工审批，禁用各底层 Agent CLI 原生的 `subagent` 与交互式 `ask` 能力。
5. **零端口面与一切皆可扩展（Zero Port Surface & Everything Extensible）**
   承袭 ZeroPluginFW ADR-010，ZeroFlow 不监听任何 TCP/UDP 端口；桌面端走 Tauri IPC，CLI/MCP/沙箱子进程走本地 Unix Domain Socket / Windows Named Pipe；Runtime、Hook、Checker、VCS、Market、Notifier 全部以 ZPF 插件形态挂载。
6. **可视化画布与声明式源码双向同源（Visual-Source Round-Trip）**
   工作流逻辑全部保存在可读、可 Git Diff 的 `.zf.yaml` 中，画布坐标与 UI 装饰隔离在 `.zf.layout.json`，确保图形编排器与文本编辑器零失真双向同步。

---

## 2. 章节索引

| 章节 | 文档 | 覆盖范围 |
| --- | --- | --- |
| 00 | [总体架构与方案选型](00-总体架构与方案选型.md) | 定位对比、四大架构支柱、技术选型、多工作空间并发拓扑 |
| 01 | [动态工作流编排语言 DSL](01-动态工作流编排语言DSL.md) | `.zf.yaml` Schema、`Workflow/Node/Step`、动态编排三大原语与布局同步 |
| 02 | [交付件系统与 `.zeroflow` 空间规范](02-交付件系统与zeroflow空间规范.md) | 目录规范、三类交付件与版本管理、只读三层防线、`README/RESUME` 生成 |
| 03 | [编排引擎与双核调度模型](03-编排引擎与双核调度模型.md) | 双核交互时序、三层状态机、CQRS 存储、Worktree 并发与断点恢复 |
| 04 | [多 Runtime 派发与隔离架构](04-多Runtime派发与隔离架构.md) | Multica 参考抽象、5 大 Runtime 适配、禁用原生 Subagent/Ask、`execenv` |
| 05 | [基础 Agent 与 Skills / CLI / Hook 规范](05-基础Agent与Skills-CLI-Hook规范.md) | `agent.md`、7 类基础角色、内置 Skills、`zf` CLI/MCP 手册与 RBAC |
| 06 | [审批中心与 Gerrit 风格产物评审](06-审批中心与Gerrit风格产物评审.md) | 热等待+挂起唤醒、问答/权限审批、PatchSet Diff 与行级批注协议 |
| 07 | [ZeroPluginFW 插件扩展与契约集](07-ZeroPluginFW插件扩展与契约集.md) | ZPF 混合加载、6 组 WIT 契约源码、`zpf.toml`/`zpf.app.toml` 示例 |
| 08 | [工作台 UI 与工作流市场设计](08-工作台UI与工作流市场设计.md) | Tauri IPC 边界、四大核心视图交互、`.zfw` 工作流包与市场分发 |
| 09 | [安全模型与工程路线图](09-安全模型与工程路线图.md) | 威胁模型、防御矩阵、Monorepo 结构、M0~M6 里程碑与测试金字塔 |

关联架构决策记录见 [`docs/adr/`](../adr/README.md)。

---

## 3. 总体分层架构

```mermaid
flowchart TB
    subgraph Surface["表现层 (Tauri v2 + React/TS)"]
        UI_Board["看板大盘"]
        UI_Flow["流详情 & 编排对话"]
        UI_Approve["审批中心 & Gerrit Review"]
        UI_Studio["图形编排 & 市场"]
    end

    subgraph Control["核心引擎层 (Pure Rust)"]
        C_Orch["双核编排层 (DAG Engine + Orchestrator Agent)"]
        C_Vault["Artifact Vault (.zeroflow 只读金库与版本)"]
        C_Approval["Approval Hub (短等待/长挂起/PatchSet)"]
        C_Store["CQRS EventSink (SQLite WAL + 物化器)"]
        C_IPC["本地 IPC 网关 (UDS / Named Pipe)"]
    end

    subgraph PluginKernel["微内核层 (ZeroPluginFW)"]
        ZPF_K["zpf-kernel (注册表 / ACL / 租约 / 热插拔)"]
    end

    subgraph Extensions["插件扩展层 (native / wasm / proc / js / exec)"]
        E_RT["zeroflow:runtime"]
        E_HK["zeroflow:hook"]
        E_CK["zeroflow:checker"]
        E_VC["zeroflow:vcs"]
        E_MK["zeroflow:market"]
        E_NF["zeroflow:notifier"]
    end

    Surface <-->|"Typed Tauri Commands & Batched Events"| Control
    Control <-->|"WIT Contract Calls"| PluginKernel
    PluginKernel --> Extensions
    E_RT -.->|"zf CLI / MCP + ZF_RUN_TOKEN"| C_IPC
```

---

## 4. 术语表

| 术语 | 英文 | 定义 |
| --- | --- | --- |
| 工作空间 | Workspace | 在 ZeroFlow 中注册并绑定一个本地项目目录的顶层协作单元 |
| 工作流模板 | Workflow Definition | 以 `.zf.yaml` 声明的静态或含动态容器的可复用工作流蓝图 |
| 工作流实例 | Flow Run | 工作流模板在某工作空间中的一次具体运行，编号形如 `20261205-001` |
| 节点 | Node | 工作流的一级编排阶段，对应 `.zeroflow/flows/<id>/01-<name>/` 目录 |
| 步骤 | Step | 工作流的最小编排与执行单元，隶属于某个 Node，可独立绑定 Agent 与 Runtime |
| 动态子图容器 | Dynamic DAG Node | `mode: dynamic_dag` 节点，依据上游 Plan 交付件在运行期实例化为多子任务 DAG |
| 交付金库 | Artifact Vault | 管理 `.zeroflow/` 的宿主核心模块，负责代理写入、模板校验、版本化与完整性核查 |
| 交付件 | Artifact / Deliverable | Node 或 Step 声明的产物，类型严格限定为 `markdown`、`code` 或 `binary` |
| 编排 Agent | Orchestrator Agent | 由 ZeroFlow 内置提供、负责与人对话及驱动引擎逐层派发与上下文传递的总控 Agent |
| 执行 Agent | Executor Agent | 绑定在具体 Node 或 Step 上、通过某 Runtime 执行具体任务的专业 Agent |
| 运行时 | Agent Runtime | 实现 `zeroflow:runtime` 契约的插件，封装具体 AI Coding CLI 或内置 Agent 引擎 |
| 补丁集 | PatchSet | 每次 `zf artifact register` 为 `markdown` 或 `code` 生成的不可变版本 `v1, v2, ...` |
| 作用域令牌 | Run Token (`ZF_RUN_TOKEN`) | 引擎签发给当前运行实体的短生命周期本地 IPC 令牌，携带最小权限边界 |

---

## 5. 文档规范约定

- 本设计文档集中的 **“必须（MUST）” / “禁止（MUST NOT）” / “应当（SHOULD）” / “可以（MAY）”** 遵循 RFC 2119 语义。
- 与 [ZeroPluginFW](../../../ZeroPluginFW/README.md) 相关的 crate 名、Loader 类型、WIT 扩展注解（`@open`、`@timeout`、`@idempotent`）及 `zpf.toml` 清单结构均以 `ZeroPluginFW` 现行实现为准。
- 文档中所有路径示例中的环境变量（如 `$ZPF_HOME`、`$WORKSPACE`）及路径占位符（如 `<flow-id>`）均不涉及实际持久化秘钥。

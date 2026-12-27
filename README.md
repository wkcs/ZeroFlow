# ZeroFlow

**ZeroFlow** 是一款面向 AI 工程化协作的**通用动态工作流工作台（Dynamic Workflow Workbench）**，底层基于 **Rust** 与 [**ZeroPluginFW (`zpf`)**](../ZeroPluginFW/README.md) 微内核插件框架构建，桌面端采用 **Tauri v2 + React/TypeScript**，提供图形化递归工作流编排器、多工作空间看板、多 Agent Runtime 自主派发、宿主真相金库与工作区 `.zeroflow/` 只读镜像，以及集「AI 提问/权限审批」与「Gerrit 风格版本对比/行级批注评审」于一体的审批中心。

> **架构状态**：已完成 M0 ~ M6 初版工程实现，并完成 **v3.0 架构设计修订**（极简内置核心 + 真 `.zfw` 工作流插件化 + 原生实时 `zf hook` + 宿主真相金库隔离 + 角色裁剪 14 工具 MCP + Superpowers 渐进披露 Skills），正按 [v3.0 P0→P2 路线图](docs/design/09-安全模型与工程路线图.md) 推进重构落地。完整设计规范见 [`docs/design/`](docs/design/README.md)，核心架构决策见 [`docs/adr/`](docs/adr/README.md)。

---

## 核心特性

- **极简内置核心 + 全领域工作流插件化（[ADR-009](docs/adr/ADR-009-极简内置核心与工作流插件资产边界.md)）**
  - ZeroFlow Core **只内置支撑运行与编排的最基础能力**：`zeroflow-core` MCP（按角色裁剪的正交工具）、`zf hook` 原生实时钩子（`pre-tool` / `post-tool` / `session-start` / `stop`）、3 个极简核心 Skill（`zf-core` / `zf-orchestrator` / `zf-workflow-studio`）与 3 个基础 Agent（`zf.core/orchestrator` / `zf.core/worker` / `zf.core/studio-copilot`），且核心 MCP/Skill/Hook 对**所有 Agent 自动默认启用**。
  - 官方内置工作流插件全面升级为 **`official-plugins/superpowers/`（v6.0.0）**（已替代旧版 `feature-delivery` 与 `hotfix-triage`），完整覆盖 15 项 Superpowers 工程方法论 Skill、8 个专业 Agent 与 7 个文档模板，结合零门槛智能分诊、三分支收敛、快车道动态升级、Worktree 物理隔离与四维工程（提示词 / 上下文 / Harness / Loop）全托管能力，随自包含 `.zfw` 插件包持久化安装并按实例锁定快照。
- **跨会话无损恢复与 RSI 递归自我改进（[设计文档 12](docs/design/12-v6-四维工程优化-Superpowers工作流与RSI自进化架构.md)）**
  - 自动维护结构化账本（`LEDGER.md`）、恢复检查点（`RESUME.md` / `STATE.json`）与全过程开发追踪档案（`journal/DEVELOPMENT_JOURNAL.md` / `trajectory.jsonl`），支持 `zf resume` 与 `SessionStart` 自动恢复注入，杜绝长会话失忆与重复返工。
  - 借鉴业界 DGM / SICA / ACE / RRSI 实现 7 维度轨迹分析、证据化改进提案、Critic/Pruner 正则化门禁、人类审批应用与可回滚增量 Playbook（`zf rsi`），持续提升工作流交付质量。
- **递归 `Workflow / Node` 动态编排 DSL（`.zf.yaml`）**
  - 统一 `start` / `task` / `workflow` / `end` 四类节点，无冗余 `Step` 层；`task` 与嵌套 `workflow` 均支持 `dynamic: true` 裂化，依据受 `zeroflow-plan/v1` 校验的上游计划安全展开并发子 DAG（支持 `approve_plan_before_expand` 展开前门禁与 `worktree: isolated` 真实 Git Worktree 隔离）。
  - 支持显式多出口路由（`next` / `error` / `branch`）、有界返工环（`on_failure.rework_to`）及 opt-in 受控图补丁（`zf_graph_patch`）。
- **宿主真相金库 + 工作区 `.zeroflow/` 单向只读镜像（[ADR-005](docs/adr/ADR-005-zeroflow目录只读防护机制.md)）**
  - SQLite WAL、不可变 `.versions/` 与 `events.jsonl` 以宿主私有目录 `$ZF_HOME/vaults/` 为唯一真相源；工作区 `.zeroflow/` 为单向物化镜像，叠加 `zf hook pre-tool` 原生实时路径校验（零正文误杀）与 BLAKE3 完整性审计。
  - 严格限定 `markdown`（支持模板校验）、`code`（Git 隐藏 Checkpoint Ref + Unified Diff PatchSet）、`binary` 三类交付件，并自动物化 `README.md` 与 `RESUME.md`。
- **双核编排与诚实分级多 Runtime 派发**
  - 确定性 Rust 引擎掌管状态机、启动自动初始化 `start`、Worktree 隔离、事件流消费与事件溯源；内置统一编排 Agent 按 `scope` 协同人类与节点调度。
  - 通过 `zeroflow:runtime@1.0.0` 适配 Tier 1（Claude Code / Codex）与 Tier 2（OpenCode / Cursor）本机已认证 CLI，诚实声明真实能力位；硬禁原生 Ask，默认放开节点内原生 Subagent（[ADR-007](docs/adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md)）。
- **审批中心与 Gerrit 风格产物评审（[ADR-006](docs/adr/ADR-006-长时审批挂起与会话恢复机制.md)）**
  - 提问、权限与 PlanGate 统一采用「15s MCP Progress 心跳保活 + 阻塞等待人类裁决 + 裁决唤醒」协议（无等待超时限制）。
  - 面向 `markdown` 与 `code` 提供任意版本 Diff 对比与行级批注线程（`Approve` / `Request Changes` / `Comment`）。

---

## 总体架构

```mermaid
flowchart TB
    subgraph Desktop["Tauri v2 Desktop Workbench (React + TypeScript)"]
        Board["工作空间看板大盘"]
        FlowDetail["工作流实时视图 & 编排对话"]
        Approval["审批中心 & Gerrit 评审台"]
        Studio["递归画布编排器 (XYFlow) & 工作流插件市场"]
    end

    subgraph Core["ZeroFlow Core (Pure Rust + SQLite WAL)"]
        Engine["确定性 DAG 引擎 & 状态机"]
        Orch["双核编排层 (zf.core/orchestrator & Worktree)"]
        Vault["Host Truth Vault ($ZF_HOME/vaults/) -> .zeroflow/ 镜像"]
        Hub["Approval Hub (阻塞等待 / 裁决唤醒 / PatchSet)"]
        IPC["本地受权 IPC 网关 (SID DACL Pipe / 0600 UDS)"]
    end

    subgraph ZPF["ZeroPluginFW (zpf-kernel)"]
        Kernel["能力注册表 / own<T> 句柄租约 / Metadata.origin / .zpk 验签"]
    end

    subgraph Plugins["底层能力插件 & 上层 .zfw 工作流插件"]
        RT["zeroflow:runtime (Claude / Codex / OpenCode / Cursor)"]
        Ext["hook / checker / vcs / market / notifier"]
        ZFW["工作流插件包 (.zfw): 领域 Agent / Skill / Template / Workflow"]
    end

    Desktop <-->|"Typed Tauri IPC + 120Hz Event Stream"| Core
    Core <-->|"WIT 强类型契约"| ZPF
    ZPF --> RT
    ZPF --> Ext
    Core --> ZFW
    RT -.->|"zf mcp (角色裁剪) / zf hook (实时拦截) + ZF_RUN_TOKEN"| IPC
```

---

## 文档导航

### 系统设计规范（[`docs/design/`](docs/design/README.md)）

| 章节 | 标题 | 核心内容 |
| --- | --- | --- |
| 索引 | [设计文档总览](docs/design/README.md) | 核心设计原则、架构总图与术语表 |
| 00 | [总体架构与方案选型](docs/design/00-总体架构与方案选型.md) | 架构支柱、双层插件体系、技术选型与多工作空间并发模型 |
| 01 | [动态工作流编排语言 DSL](docs/design/01-动态工作流编排语言DSL.md) | 递归 `Workflow/Node` `.zf.yaml` 规范、动态裂化、返工环与插件资产解析 |
| 02 | [交付件系统与 `.zeroflow` 空间规范](docs/design/02-交付件系统与zeroflow空间规范.md) | 宿主真相金库 + `.zeroflow/` 镜像、三类交付件、防篡改防线与 `README/RESUME` |
| 03 | [编排引擎与双核调度模型](docs/design/03-编排引擎与双核调度模型.md) | 双核协同、两层状态机、子流收敛、真实 Worktree 隔离与事件流消费 |
| 04 | [多 Runtime 派发与隔离架构](docs/design/04-多Runtime派发与隔离架构.md) | Tier 1/2 Runtime 诚实能力矩阵、原生 `zf hook` 装配与渐进披露 `execenv` |
| 05 | [核心内置 Agent、Skills、MCP、CLI 与 Hook 规范](docs/design/05-基础Agent与Skills-CLI-Hook规范.md) | 内置核心 vs 插件边界、2 基础 Agent、Superpowers Skills、14 正交 MCP/CLI 工具与原生 Hook |
| 06 | [审批中心与 Gerrit 风格产物评审](docs/design/06-审批中心与Gerrit风格产物评审.md) | 阻塞等待与裁决唤醒、PatchSet Diff、行级批注与结构化回传 |
| 07 | [ZeroPluginFW 插件扩展与契约集](docs/design/07-ZeroPluginFW插件扩展与契约集.md) | 6 组 WIT 契约、`zf hook` 实时调用链与 ZPF 安全原语 |
| 08 | [工作台 UI 与工作流插件市场设计](docs/design/08-工作台UI与工作流市场设计.md) | Tauri 通信契约、四大视图交互、自包含 `.zfw` 插件包与持久化快照 |
| 09 | [安全模型、工程结构与演进路线图](docs/design/09-安全模型与工程路线图.md) | 威胁防御矩阵、目录结构、v3.0 P0→P2 重构路线图与测试金字塔 |
| 12 | [v6.0 四维工程优化、Superpowers 工作流与 RSI 自进化架构](docs/design/12-v6-四维工程优化-Superpowers工作流与RSI自进化架构.md) | 借鉴 `superpowers`/`gsd-core`/`OpenSpec` 的四维工程托管、跨会话恢复、超越原版 Superpowers 插件与 DGM/ACE/RRSI 自进化闭环 |

### 架构决策记录（[`docs/adr/`](docs/adr/README.md)）

| 编号 | 决策主题 | 状态 |
| --- | --- | --- |
| [ADR-001](docs/adr/ADR-001-桌面端UI技术栈选型.md) | 桌面端 UI 技术栈选型（Tauri v2 + React/TS over Rust Core） | 已决定 |
| [ADR-002](docs/adr/ADR-002-工作流编排DSL格式.md) | 工作流编排 DSL 格式（YAML `.zf.yaml` + `.zf.layout.json`） | 已决定 |
| [ADR-003](docs/adr/ADR-003-动态编排模式.md) | 动态编排模式（动态容器 + Schema Plan + 可选展开门禁） | 已决定 |
| [ADR-004](docs/adr/ADR-004-双核编排控制面.md) | 双核编排控制面（确定性 Rust 引擎 + 内置编排 Agent） | 已决定 |
| [ADR-005](docs/adr/ADR-005-zeroflow目录只读防护机制.md) | `.zeroflow` 交付金库防篡改与宿主真相隔离机制（v3） | 已修订 |
| [ADR-006](docs/adr/ADR-006-长时审批挂起与会话恢复机制.md) | 长时审批挂起、保活心跳与会话恢复机制（v3） | 已修订 |
| [ADR-007](docs/adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md) | Runtime 原生交互与 Subagent 分层管控策略（v3） | 已修订 |
| [ADR-008](docs/adr/ADR-008-代码交付件版本管理模型.md) | 代码交付件版本管理模型（Git 隐藏 Ref Checkpoint + PatchSet） | 已决定 |
| [ADR-009](docs/adr/ADR-009-极简内置核心与工作流插件资产边界.md) | 极简内置核心与工作流插件资产边界 | 已决定 |

---

## 快速启动与验证

### 1. 启动 Tauri 桌面工作台

- **使用已构建前端启动（零开放端口，无需 Vite）**：

```powershell
yarn --cwd apps/desktop build
cargo run -p zeroflow-desktop --features custom-protocol
```

- **前端热重载开发模式**：

```powershell
yarn --cwd apps/desktop tauri dev
```

### 2. 运行 `zf` CLI

```powershell
cargo run -p zf-cli -- --help
cargo run -p zf-cli -- market keygen --out publisher.pkcs8
```

### 3. 全工作区静态检查与测试套件

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p zeroflow-desktop --features custom-protocol --all-targets -- -D warnings
cargo test --workspace
```

### 4. 三平台安装包打包（Windows / macOS / Linux）

支持在本地一键构建当前平台原生安装包（自动内嵌前端、官方资产与同版本 `zf` CLI sidecar，并生成 `SHA256SUMS.txt`），或通过 [`.github/workflows/release.yml`](.github/workflows/release.yml) 推送 `v*` Tag 自动化构建三平台发行包（macOS `.dmg`、Windows NSIS `-setup.exe` / WiX `.msi`、Linux `.deb` / `.rpm` / `.AppImage`）。完整前置依赖与签名说明见 [`docs/packaging.md`](docs/packaging.md)：

```bash
# 本地自动识别宿主平台并打包
yarn --cwd apps/desktop package

# 指定平台快捷命令
yarn --cwd apps/desktop package:mac
yarn --cwd apps/desktop package:mac:universal
yarn --cwd apps/desktop package:win
yarn --cwd apps/desktop package:linux
```

---

## 许可证

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](https://github.com/the-shop/mitnc/blob/v1.1/versions/MITNC-1.0/LICENSE)

本项目采用 **MIT + NO CLAUDE License（MITNC-1.0）**，完整条款见根目录 [`LICENSE`](LICENSE)。

- 向任何非排除方授予 MIT 风格的完整权利（使用、复制、修改、合并、发布、分发、再许可与销售），商业使用、派生与转售均不受限。
- 明确排除 Anthropic, PBC 及其关联方、代表其行事的员工与承包商，以及由其拥有、运营或控制的爬虫、训练管线、评测工具、模型与服务（含 Claude、Claude Code、ClaudeBot 等）；对其保留全部权利并明确退出文本与数据挖掘授权（含 EU 2019/790 第 4(3) 条），任何向其再许可的行为均无效。
- 独立第三方被许可人仍可使用自选工具使用本项目，但这不会向 Anthropic 授予任何权利；本项目为源码开放（Source-Available）而非 OSI 开源许可证，许可证原文见上游 [the-shop/mitnc](https://github.com/the-shop/mitnc)。

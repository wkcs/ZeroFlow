# ZeroFlow

**ZeroFlow** 是一款面向 AI 工程化协作的**动态工作流工作台（Dynamic Workflow Workbench）**，底层基于 **Rust** 与 [**ZeroPluginFW (`zpf`)**](../ZeroPluginFW/README.md) 微内核插件框架构建，桌面端采用 **Tauri v2 + React/TypeScript**，提供图形化工作流编排器、多工作空间看板、多 Agent Runtime 自主派发、只读受控交付件金库（`.zeroflow`），以及集「AI 提问/权限审批」与「Gerrit 风格版本对比/行级批注评审」于一体的审批中心。

> **当前实现状态**：已完成 **M0 ~ M6 全阶段核心与桌面端实现**（8 个核心引擎与 CLI Crate、11 个 ZeroPluginFW 插件全覆盖 6 组 WIT 契约、Tauri v2 + React/XYFlow 桌面工作台与端到端安全渗透验证套件）。完整设计规范见 [`docs/design/`](docs/design/README.md)，核心架构决策见 [`docs/adr/`](docs/adr/README.md)。

---

## 核心特性

- **分层声明式与动态工作流 DSL（`.zf.yaml`）**
  - 支持 `Workflow -> Node -> Step` 三级编排（`Step` 为最小执行与 Agent 绑定单元），支持全局共享 `hooks` / `skills` / `cli` / `mcp` 及细粒度覆盖。
  - 支持 `dynamic_dag` 动态子图容器节点：上游规划节点（如“开发任务拆分”）产出受 `zeroflow-plan/v1` Schema 校验的交付件后，引擎可按模板安全展开为多实例并行 DAG 子图（支持 `approve_plan_before_expand` 展开前人工门禁）。
  - 支持 `transitions` 条件路由、`on_failure.rework_to` 局部返工环及受控图补丁（`zf graph patch`）。
- **`.zeroflow` 只读交付金库与状态物化**
  - 严格限定 `markdown`（支持模板校验）、`code`（Git 隐藏 Checkpoint Ref + Unified Diff PatchSet）、`binary` 三类交付件，通过 `zf artifact register` 代理登记与不可变版本管理。
  - 结合 OS 只读沙箱、本地 IPC 作用域令牌代理写入、PreToolUse Hook 拦截与 BLAKE3 哈希审计，确保 `.zeroflow` 对所有 AI 严格只读。
  - 自动物化每个工作流目录下的 `README.md`（进度、运行/返工/人工次数、审批日志）与 `RESUME.md`（新会话断点恢复指南）。
- **双核编排与多 Runtime 自主派发（参考 Multica）**
  - 确定性 Rust 引擎掌管 DAG 状态机、动态图展开、看门狗、事件溯源与锁；ZeroFlow 内置编排 Agent 掌管自然语言对话、上下文提炼与派发决策。
  - 通过 `zeroflow:runtime@1.0.0` 插件契约统一调度 Claude Code、Codex、OpenCode、Cursor 及内置 `zf.runtime.zero`（基于 `ZeroPluginFW`），并**禁用所有 Runtime 原生 Subagent 与 Ask 工具**，由 ZeroFlow 统一管控派发与审批。
- **审批中心与 Gerrit 风格产物评审**
  - AI 提问与权限申请统一经 `zf ask` / `zf permission request` 上报审批中心；支持短窗口热等待与超时无损挂起/唤醒。
  - 面向 `markdown` 与 `code` 交付件提供 PatchSet 任意版本对比（`v(N-1) vs vN` / `Base vs Latest`）、Unified/Split Diff 与行级批注线程（`Approve` / `Request Changes` / `Comment`），提交后自动结构化回传 AI 或触发返工。
- **基于 ZeroPluginFW 的全插件扩展与工作流市场**
  - 以 WIT 强类型契约开放 Runtime、Hook、Artifact Checker、VCS、Market Source、Notifier 六大扩展点；零 TCP/UDP 监听端口，本地 IPC 通信，兼容 `.zpk` 签名包与工作流市场包分发。

---

## 总体架构

```mermaid
flowchart TB
    subgraph Desktop["Tauri v2 Desktop Workbench (React + TypeScript)"]
        Board["工作空间看板大盘"]
        FlowDetail["工作流实时视图 & 编排对话"]
        Approval["审批中心 & Gerrit 评审台"]
        Studio["图形化编排器 (XYFlow) & 工作流市场"]
    end

    subgraph Core["ZeroFlow Core (Pure Rust + SQLite WAL)"]
        Engine["确定性 DAG 引擎 & 状态机"]
        Orch["内置编排 Agent 协同层"]
        Vault["Artifact Vault (.zeroflow 代理写入 & 版本库)"]
        Hub["Approval Hub (挂起/唤醒 & PatchSet 线程)"]
        IPC["本地 IPC 网关 (UDS / Named Pipe): 服务 zf CLI & MCP"]
    end

    subgraph ZPF["ZeroPluginFW (zpf-kernel)"]
        Kernel["能力注册表 / own<T> 句柄租约 / OS 沙箱 / .zpk 验签"]
    end

    subgraph Plugins["ZPF 扩展插件生态"]
        RT["zeroflow:runtime (Claude / Codex / OpenCode / Cursor / Zero)"]
        Ext["hook / checker / vcs / market / notifier"]
    end

    Desktop <-->|"Typed Tauri IPC + 120Hz Event Stream"| Core
    Core <-->|"WIT 强类型契约"| ZPF
    ZPF --> Plugins
    RT -.->|"子进程通过 zf CLI / MCP 回调"| IPC
```

---

## 文档导航

### 系统设计规范（[`docs/design/`](docs/design/README.md)）

| 章节 | 标题 | 核心内容 |
| --- | --- | --- |
| 索引 | [设计文档总览](docs/design/README.md) | 核心设计原则、架构总图与术语表 |
| 00 | [总体架构与方案选型](docs/design/00-总体架构与方案选型.md) | 架构支柱、技术选型与多工作空间并发模型 |
| 01 | [动态工作流编排语言 DSL](docs/design/01-动态工作流编排语言DSL.md) | `.zf.yaml` 规范、`dynamic_dag` 动态展开、返工环与双向画布同步 |
| 02 | [交付件系统与 `.zeroflow` 空间规范](docs/design/02-交付件系统与zeroflow空间规范.md) | 目录布局、三类交付件、只读三层防线与 `README/RESUME` 生成 |
| 03 | [编排引擎与双核调度模型](docs/design/03-编排引擎与双核调度模型.md) | 确定性引擎 + 编排 Agent 边界、状态机、CQRS 与恢复协议 |
| 04 | [多 Runtime 派发与隔离架构](docs/design/04-多Runtime派发与隔离架构.md) | Runtime 适配、禁用原生 Subagent/Ask、`execenv` 与看门狗 |
| 05 | [基础 Agent 与 Skills / CLI / Hook 规范](docs/design/05-基础Agent与Skills-CLI-Hook规范.md) | `agent.md`、7 类基础角色、内置 Skills、`zf` CLI/MCP 与 RBAC |
| 06 | [审批中心与 Gerrit 风格产物评审](docs/design/06-审批中心与Gerrit风格产物评审.md) | 热等待与长挂起唤醒、PatchSet Diff、行级批注与结构化回传 |
| 07 | [ZeroPluginFW 插件扩展与契约集](docs/design/07-ZeroPluginFW插件扩展与契约集.md) | 6 大 WIT 契约定义、`zpf.toml`/`zpf.app.toml` 与混合加载架构 |
| 08 | [工作台 UI 与工作流市场设计](docs/design/08-工作台UI与工作流市场设计.md) | Tauri 通信契约、四大核心页面交互与工作流市场包分发 |
| 09 | [安全模型与工程路线图](docs/design/09-安全模型与工程路线图.md) | 威胁模型、Monorepo 目录规划、M0~M6 里程碑与测试策略 |

### 架构决策记录（[`docs/adr/`](docs/adr/README.md)）

| 编号 | 决策主题 | 状态 |
| --- | --- | --- |
| [ADR-001](docs/adr/ADR-001-桌面端UI技术栈选型.md) | 桌面端 UI 技术栈选型（Tauri v2 + React/TS over Rust Core） | 已决定 |
| [ADR-002](docs/adr/ADR-002-工作流编排DSL格式.md) | 工作流编排 DSL 格式（YAML `.zf.yaml` + `.zf.layout.json`） | 已决定 |
| [ADR-003](docs/adr/ADR-003-动态编排模式.md) | 动态编排模式（`dynamic_dag` + Schema Plan + 可选展开门禁） | 已决定 |
| [ADR-004](docs/adr/ADR-004-双核编排控制面.md) | 双核编排控制面（确定性 Rust 引擎 + 内置编排 Agent） | 已决定 |
| [ADR-005](docs/adr/ADR-005-zeroflow目录只读防护机制.md) | `.zeroflow` 目录只读防护机制（沙箱 + IPC 代理 + Hook + 哈希） | 已决定 |
| [ADR-006](docs/adr/ADR-006-长时审批挂起与会话恢复机制.md) | 长时审批挂起与会话恢复机制（短热等待 + 优雅挂起唤醒） | 已决定 |
| [ADR-007](docs/adr/ADR-007-禁用Runtime原生Subagent与Ask策略.md) | 禁用 Runtime 原生 Subagent 与 Ask 工具的三层强制策略 | 已决定 |
| [ADR-008](docs/adr/ADR-008-代码交付件版本管理模型.md) | 代码交付件版本管理模型（Git 隐藏 Ref Checkpoint + PatchSet） | 已决定 |

---

## 工程目录结构与组件清单

```text
ZeroFlow/
├── contracts/       # 6 组 WIT 契约集 (zeroflow:runtime / hook / checker / vcs / market / notifier)
├── crates/          # zf-contracts, zf-store, zf-vault, zf-market, zf-host, zf-engine, zf-orchestrator, zf-cli
├── plugins/         # 11 个 ZPF 插件:
│                    #   Runtime: zf-runtime-{zero,claude,codex,opencode,cursor}
│                    #   扩展点:  zf-hook-builtin, zf-checker-builtin, zf-vcs-git,
│                    #            zf-market-local, zf-market-git, zf-notifier-desktop
├── builtins/        # 内置 7 类 agent.md, 4 套 SKILL.md, 5 个 Markdown 模板与示例工作流
├── apps/desktop/    # Tauri v2 + React 19 + TypeScript + XYFlow 桌面工作台
└── docs/            # design/ (00~09) 与 adr/ (ADR-001~008)
```

---

## 快速启动与验证

### 1. 启动 Tauri 桌面工作台

- **直接使用已构建前端启动（零开放端口，无需 Vite）**：

```powershell
yarn --cwd apps/desktop build
cargo run -p zeroflow-desktop --features custom-protocol
```

- **前端热重载开发模式**：

```powershell
yarn --cwd apps/desktop tauri dev
```

### 2. 运行 `zf` CLI 与工作流市场包签名

```powershell
cargo run -p zf-cli -- --help
cargo run -p zf-cli -- flow validate builtins/workflows/feature-delivery.zf.yaml
cargo run -p zf-cli -- market keygen --out publisher.pkcs8
```

### 3. 全工作区静态检查与测试套件

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p zeroflow-desktop --features custom-protocol --all-targets -- -D warnings
cargo test --workspace
```

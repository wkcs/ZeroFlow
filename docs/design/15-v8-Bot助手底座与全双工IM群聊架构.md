# 15 · v8.0 Bot 助手底座、`zf daemon` 无头常驻与全双工 IM 群聊架构

> **文档状态**：正式架构设计方案（待评审与分阶段实施）
> **设计范围**：ZeroFlow Bot 可组合助手底座（`crates/zf-bot`）、无头常驻守护进程（`zf daemon`）、全双工 IM 通道契约（`zeroflow:channel@1.0.0`）与多飞书机器人插件（`plugins/zf-channel-feishu`）、站内/飞书双向桥接多 Bot 群聊（`CollaborationRoom`）、一等行动项追踪与主动巡检引擎、Agent-First Bot 管理 CLI、数据模型与桌面端 UI 规划。
> **关联基线**：[00-总体架构与方案选型](00-总体架构与方案选型.md)、[07-ZeroPluginFW插件扩展与契约集](07-ZeroPluginFW插件扩展与契约集.md)、[14-v7-通用控制面重构与五维工程架构](14-v7-通用控制面重构与五维工程架构.md)、[ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md)、[ADR-011](../adr/ADR-011-能力底座不定义Bot与无头Daemon常驻架构.md)。
> **语义约定**：本文档中的「必须（MUST）」「禁止（MUST NOT）」「应当（SHOULD）」「可以（MAY）」遵循 RFC 2119 规范。

---

## 0. 背景、竞品调研结论与设计第一性原理

### 0.1 背景与目标

ZeroFlow 已经具备强契约动态工作流引擎（DAG / Wave / Worktree）、多 Runtime BYOS 调度、宿主真相金库、审批与 Gerrit 评审中心、Studio Copilot 以及基于 `zeroflow-ui` MCP 与 `zf` CLI 的控制面（见 [protocol.rs](../../crates/zf-workbench/src/protocol.rs) 与 [README.md](../../README.md)）。但目前系统仍以**「单条工作流运行」**和**「桌面端打开时在线」**为中心，缺少一个站在工作流之上的**长期常驻、跨项目、可接入外部通讯软件（如飞书）的助手层**：

- 无法在离开电脑时通过飞书发起工作流、回答 `zf_ask` 或点击审批按钮；
- 无法将口头承诺、阻塞门禁、Gerrit Blocker 统一沉淀为持续跟进的行动项；
- 无法让多个各有所长的助手进群协作（含真实拉起飞书群并邀请同事与多个飞书机器人进群）；
- 现有 [notifier.rs](../../crates/zf-workbench/src/notifier.rs) 仅提供单向 Webhook 告警推送，不具备全双工入站、交互回调、建群拉人与会话路由能力。

### 0.2 竞品调研对比与取舍矩阵

| 维度 | **OpenClaw** | **Grok Bot** | **Orca** | **ZeroFlow v8.0 借鉴与取舍** |
| --- | --- | --- | --- | --- |
| **核心定位** | 自托管个人 AI 网关与 7×24 守护助手（IM-first） | 永远在线的数字员工（Cloud Computer + Multi-Bot） | 本地/远端多编码 Agent 编排工作台（Worktree-first + Orca Bots） | **工作流之上的可组合助手底座**：柔性助手接住意图、记忆与协作；刚性工作流（L2）保证强契约交付 |
| **IM 通道与飞书接入** | 中心化 Gateway + `@openclaw/feishu` 默认 **WebSocket 长连接**（免公网 IP/Webhook）、交互卡片、`dmPolicy` 配对码、`groupPolicy` + `@mention` 门禁 + 过滤 `@all` | Slack / X / 会议接入，偏向账号级外部连接器 | Slack / Linear / GitHub + 移动端伴侣 App 决策推送 | **吸收 OpenClaw 飞书 WS 长连接 + 卡片回调 + 配对/群门禁**，升级为 ZPF `zeroflow:channel@1.0.0` 契约，并支持**多 Bot 绑定多个独立飞书 App** |
| **人格与记忆体系** | 文件化三层透明记忆：`SOUL.md` / `USER.md` / `AGENTS.md` + `MEMORY.md` + `memory/YYYY-MM-DD.md` | **One-Memory-Per-Bot**：记忆绑定 Bot 实体而非单次会话，跨聊沉淀 | 本地 `SOUL.md` + 目录上下文 | **融合两者**：`One-Memory-Per-Bot` 语义 + 透明 Markdown 文件落盘（`$ZF_HOME/bots/<bot_id>/`）+ SQLite 索引，叠加会话短期上下文隔离防串话 |
| **主动推进机制** | `HEARTBEAT.md` 周期自检（无事则 `HEARTBEAT_OK` 静默）+ Cron 定时作业 | **Routines**：将操作沉淀为定时/事件驱动例程 | 定时 Automations + 外部事件触发 | 提供可自由开关组合的 **`work_mode` 原语**（`reactive` / `event_triggers` / `heartbeat` / `routines`）+ 一等 `ActionItem` 账本 |
| **多 Bot 群聊与协作** | 单 Gateway 多 Agent + Bindings，偏 1-to-1 绑定 | 多 Bot 群聊 + 自主 `Bot-to-Bot Delegation` | Team Group Chats，多专职 Bot 共享上下文并受人工暂停门禁约束 | 统一 `CollaborationRoom`（站内多 Bot 群 ⇄ 飞书真实群双向桥接）+ `RoomModerator` 全局去重与 `max_bot_hops` 防循环 |
| **执行底座** | 偏松散 Skill + Shell，缺结构化 DAG 与血缘评审 | 共享云端持久化 VM，缺本地 BYOS CLI 编排 | BYOS 本地 CLI + Worktree + Coordinator-Worker + MCP | **发挥既有护城河**：完全复用 `zeroflow:runtime@2.0.0` 插件、DAG/Wave、宿主真相金库、审批中心与 RSI |
| **安全与风控** | 配对码、白名单、按 Agent 隔离 | Auto Review 自动拦截高风险外发与凭据操作 | 决策门禁暂停 + 移动端确认 | `BotPolicyGuard` 四级确定性护栏 + Harness 物理锁 + 双端同步确认卡片 |

### 0.3 五条不可妥协的设计第一性原理

1. **提供能力，不定义 Bot（Capabilities, Not Personas）**：ZeroFlow Core **禁止**预定义写死的 Bot 角色枚举（如写死 `ChiefOfStaff | Specialist | Supervisor`）或写死的工作模式。系统只提供正交的能力原语（记忆、工作模式、执行配置、工具权限、工作流绑定、通道绑定、群聊策略），由用户通过桌面端 UI 或 `zf bot` CLI 自由创建、命名、配置、克隆和删除任意数量的 Bot。官方仅可在资产市场提供**可选的** Starter Blueprint 配置范例（非硬编码枚举）。
2. **助手位于工作流之上**：Bot 不是另一套工作流引擎，也不是重复造一个 `PlainChat`。复杂交付应当由 Bot 下沉发起并监护 ZeroFlow 工作流（L2），自身专注于跨项目协调、行动项追踪、外部沟通与流程优化。
3. **无头 `zf daemon` 是单一真相运行时**：IM 通道与定时巡检要求 7×24 在线，不能依赖桌面窗口是否打开。桌面端、CLI、远端 SSH 接入统一附着到同一个单例守护进程 `zf daemon`。
4. **完全复用 BYOS Runtime 插件**：Bot **禁止**自建独立的 LLM HTTP 客户端，统一复用 `zeroflow:runtime@2.0.0` 插件体系，并通过按场景划分的 `ExecutionProfile` 平衡质量、延迟与成本。
5. **零端口面与零公网暴露**：`zf daemon` 严格延续 ZeroFlow 零端口面安全红线，仅监听用户级本地 IPC（Unix `0600` Socket / Windows SID DACL Named Pipe）；飞书通道默认采用出站 WebSocket 长连接，无需暴露公网 HTTP 端点或 SSL 证书。

---

## 1. 五层产品定位与功能边界

### 1.1 总体分层架构

```mermaid
flowchart TB
    subgraph L4["L4 · 助手与群聊层（工作流之上 · 长期常驻 · 跨项目 / 跨渠道）"]
        Bots["用户自定义 Bot 集合（零写死角色）\n自由组合 Soul / Memory / WorkMode / Bindings / Policy"]
        Rooms["协作群聊 CollaborationRoom\n站内多 Bot 群 ⇄ 飞书真实群双向桥接"]
        Actions["行动项与日程中枢\nActionItem + Heartbeat / Cron / Event Triggers"]
    end

    subgraph L3["L3 · 指挥与决策层（全局态势 · 人类拍板）"]
        Tower["运行态势 Control Tower"]
        Inbox["审批中心 & Gerrit 评审台"]
        Ops["运维度量 & RSI 演进台"]
    end

    subgraph L2["L2 · 结构化工作流层（单次交付生命周期 · 强契约）"]
        Flow["工作流实例 Flow（DAG / Wave / Worktree / 交付件血缘）"]
        Orch["流内编排器 zf.core/orchestrator"]
        Studio["编排工坊 Studio & studio-copilot"]
    end

    subgraph L1["L1 · 即席沙盒层（单项目临时对话）"]
        Plain["普通对话 PlainChat（免编排快速改码 / 问答）"]
    end

    subgraph L0["L0 · 无头守护底座与插件内核（zf daemon）"]
        Backend["WorkbenchBackend（单一真相源 · SQLite WAL · Host Vault）"]
        RT["zeroflow:runtime@2.0.0 插件（BYOS CLI）"]
        Chan["zeroflow:channel@1.0.0 插件（多飞书 App WS / 其他 IM）"]
        Notify["notifier.rs（单向轻量 Webhook 告警）"]
    end

    Chan <--> L4
    L4 -->|"查询态势 / 透传审批卡片 / 读取指标"| L3
    L4 -->|"发起 / 监护 / 优化 / 绑定"| L2
    L4 -->|"按需委派即席任务"| L1
    L3 --- Backend
    L2 --- Backend
    L1 --- Backend
    Backend --- RT
    Backend --- Notify
```

### 1.2 邻近模块职责边界对照

| 功能模块 | 层级 | 生命周期 | 职责边界（做什么 / 不做什么） |
| --- | --- | --- | --- |
| **Bot（自定义助手）** | L4 | 长期常驻 | **做**：跨会话人格与记忆、理解碎片意图、跟踪行动项、按自选工作模式主动巡检、绑定 0~N 个飞书机器人与 0~N 条工作流、操纵 ZeroFlow 全量能力。<br>**不做**：不亲自充当重型代码流水线执行器，不绕过交付件金库与安全底线。 |
| **CollaborationRoom（协作群聊）** | L4 | 随议题存在，可归档 | **做**：承载多用户 + 多 Bot 共享黑板、显式委托与路由防循环、双向桥接飞书真实群、汇总群内审批卡片与行动项。 |
| **Control Tower / Approval Center** | L3 | 持久化系统视图 | **做**：复杂 Gerrit 行级 Diff 评审与全局图表大屏仍在桌面端完成；轻量确认与审批同步投递到飞书交互卡片，双端状态保持单一真相源。 |
| **Flow / Flow Orchestrator** | L2 | 单次任务级 | **做**：只负责单条 Flow 内部的节点派发、返工、Wave 收敛与活图修改；不处理跨项目事务与外部 IM 社交关系。 |
| **Studio Copilot** | L2 | 绑定当前草稿会话 | **做**：专注画布内 `.zf.yaml` 编写与 `lint / dry-run` 校验；**可被上层 Bot 作为子能力调用**以生成工作流优化草案。 |
| **PlainChat（普通对话）** | L1 | 一次性临时会话 | **做**：单工作区免编排快速问答与小修小补；无长期独立记忆、无定时巡检、无跨工作区统筹、无 IM 账号绑定。 |
| **`notifier.rs`（单向告警）** | L0 | 随事件即时推送 | **做**：面向群 Webhook（无 App 凭据/长连接）的单向只读通知推送，零门槛、无状态、低权限；**与 `zeroflow:channel` 并存不替代**。 |

---

## 2. `zf daemon` 无头常驻架构

### 2.1 进程模型与单一真相源

ZeroFlow 现有 [server.rs](../../crates/zf-workbench/src/server.rs) 已具备基于 `WorkbenchBackend`（[state.rs](../../crates/zf-workbench/src/state.rs)）的纯 Rust 无头 `serve_io` 循环与 `WireMessage` 线协议（[protocol.rs](../../crates/zf-workbench/src/protocol.rs)）。`zf daemon` 在此基础上演进为**单例常驻宿主守护进程**：

- **单例锁与元数据**：启动时对 `$ZF_HOME/daemon.lock` 加跨平台独占文件锁，并原子写入 `$ZF_HOME/daemon.pid` 与 `$ZF_HOME/daemon.json`（含协议版本、启动时间、IPC 端点路径、PID）。若检测到已有活跃实例，直接拒绝重复拉起或返回现有实例状态。
- **生命周期托管**：`zf daemon` 独家持有 `WorkbenchBackend`（SQLite WAL `desktop.db`、ZPF 插件宿主、`WorkflowEngine` 缓存、`BotRuntimeManager`、`ChannelGateway`、`RoutineScheduler`、`RoomModerator`），避免桌面端与 CLI 双进程同时写 SQLite 或双份连接飞书 WS。
- **优雅关停与孤儿恢复**：响应 `SIGTERM` / `SIGINT` / `daemon.shutdown` RPC，先停止接收入站事件并刷盘未完成队列、发送通道离线收尾、等待在途状态落库，最后释放 `daemon.lock` 并清理 socket 文件；异常崩溃重启后自动执行 `reconcile_orphaned_running_state` 与未决入站队列重放。
- **与 `zf serve --stdio` 的关系**：保留 `zf serve --stdio` 作为 SSH 远端零端口桥接入口；新增 `zf serve --attach`（自动连接或按需拉起远端本机 `zf daemon` 并做字节流透传），使远端服务器上的常驻 Bot 与本地桌面端无缝对接。

### 2.2 多客户端连接拓扑（零端口面）

```mermaid
flowchart LR
    subgraph Clients["多路并发客户端（瘦客户端）"]
        Desktop["Tauri 桌面端\n(自动探测 / 按需拉起 / 断线重连)"]
        CLI["zf CLI\n(zf bot / room / channel / action / daemon)"]
        SSH["远端 SSH 客户端\n(zf serve --attach 透传)"]
    end

    subgraph IPC["用户级本地 IPC（零 TCP/UDP 端口）"]
        Sock["Unix: $ZF_HOME/daemon.sock (chmod 0600)\nWindows: \\\\.\\pipe\\zeroflow-daemon-<sid> (SID DACL)"]
    end

    subgraph Daemon["zf daemon（单例常驻宿主）"]
        Mux["多路连接复用器\n(复用 WireMessage 帧 + 事件广播扇出)"]
        WB["WorkbenchBackend"]
        BotCore["zf-bot 引擎\n(BotRegistry / ActionStore / Scheduler / RoomModerator)"]
        ChanGW["ChannelGateway\n(多飞书 App 独立 WS 连接池)"]
        Mux --- WB
        WB --- BotCore
        BotCore --- ChanGW
    end

    Desktop <--> Sock
    CLI <--> Sock
    SSH <--> Sock
    Sock <--> Mux
```

- **协议复用**：完全复用既有 `WireMessage`（`Ready` / `Request` / `Response` / `Event` / `Ping` / `Pong`）与 `@@ZF_RPC@@` 帧编码（[protocol.rs](../../crates/zf-workbench/src/protocol.rs)），每条客户端连接独立拥有 `ev_rx` 事件订阅与并发请求派发协程；客户端断开**绝不**终止守护进程或影响其他客户端与飞书长连接。
- **桌面端自动托管策略**：
  - 桌面端启动时优先探测并附着 `$ZF_HOME/daemon.sock` / Named Pipe；
  - 若不存在活跃 daemon，桌面端自动在后台拉起 `zf daemon start --background`（**Windows 必须遵守 `AGENTS.md` 红线**：通过 `zf_vault::proc::hidden_command` 或 `configure_isolated_command` 设置 `CREATE_NO_WINDOW`，杜绝弹出黑色控制台窗口）；
  - 用户关闭桌面窗口时默认仅断开 UI 连接，daemon 继续在后台维持飞书长连接与定时巡检；若用户希望彻底退出，可在托盘菜单或 CLI 执行 `zf daemon stop`。

### 2.3 安全与跨平台系统服务

| 平台 | 本地 IPC 端点与访问控制 | 推荐后台常驻方案（`zf daemon install-service`） |
| --- | --- | --- |
| **macOS** | `$ZF_HOME/daemon.sock`（权限 `0600`，仅当前 UID 可连） | 生成并注册 `~/Library/LaunchAgents/io.zeroflow.daemon.plist`（`launchd`） |
| **Linux** | `$ZF_HOME/daemon.sock`（权限 `0600`，支持 `$XDG_RUNTIME_DIR` 回退） | 生成并注册 `~/.config/systemd/user/zeroflow-daemon.service`（`systemd --user`） |
| **Windows** | `\\.\pipe\zeroflow-daemon-<SID>`（显式 SID DACL + `PIPE_REJECT_REMOTE_CLIENTS`） | 注册用户登录计划任务（Task Scheduler，无窗口隐藏启动） |

---

## 3. 「不定义 Bot」的可组合 Bot 领域模型（`crates/zf-bot`）

### 3.1 零写死角色与自由创建原则

- ZeroFlow Core **必须**将 Bot 建模为**通用、数据驱动、完全可组合的实体**，**禁止**在 Rust 枚举、数据库约束或前端表单中写死任何业务角色类型（如 `chief`、`ops`、`pm`、`reviewer`）。
- 唯一允许内置的只是「空白创建」与可选的资产包范本（Starter Blueprints，实质只是一份预填好的 `bot.toml` + `SOUL.md` 文本草稿，导入后与用户手建 Bot 100% 等价，可任意增删改）。
- 用户可以随时通过 UI 或 CLI 创建 0 个、1 个或 N 个 Bot，每个 Bot 独立拥有自己的：
  - 标识符（`bot_id`）、显示名（`name`）、头像/颜色标记、简介（`description`）与标签（`tags`）；
  - 人格与长期记忆目录；
  - 执行配置（`execution`）；
  - 灵活可组合的工作模式（`work_mode`）；
  - 能力开关与自主权限矩阵（`capabilities` / `autonomy`）；
  - 授权作用域（`scopes`）、工作流绑定（`workflow_bindings`）、通道绑定（`channel_bindings`）与群聊策略（`group_policy`）。

### 3.2 宿主目录结构与 `One-Memory-Per-Bot` 透明记忆

所有 Bot 的可读配置与长期记忆统一落盘于宿主真相目录 `$ZF_HOME/bots/<bot_id>/`（用户与外部编辑器可直接阅读/修改，改动自动热加载或通过版本校验生效）：

```text
$ZF_HOME/bots/<bot_id>/
├── bot.toml                  # 声明式主配置（执行、工作模式、权限、绑定、群策略）
├── SOUL.md                   # 身份、语气、价值观与沟通风格（完全由用户自定义）
├── USER.md                   # 对协作对象/主人的偏好、习惯与术语表
├── POLICY.md                 # 自主决策准则（语义层面补充，硬边界由 bot.toml 的 autonomy 物理锁死）
├── MEMORY.md                 # 长期高价值提炼记忆（受体积上限与自动归并管理）
├── HEARTBEAT.md              # 可选：周期巡检自检清单（仅启用 heartbeat 模式时使用）
├── memory/
│   └── YYYY-MM-DD.md         # 每日情景日志（供回溯检索与定期摘要归并进 MEMORY.md）
├── extra_instructions/       # 可选：用户自定义附加规则/领域知识 Markdown 片段
└── runtime/                  # 宿主受管运行态（会话映射、短期缓存、游标；不污染人工记忆文件）
```

**记忆隔离与共享法则**：
- **长期记忆跨渠道共享（`One-Memory-Per-Bot`）**：同一个 Bot 在桌面端私聊、站内群聊、飞书私聊或飞书群聊中，共享同一份 `SOUL.md` / `USER.md` / `POLICY.md` / `MEMORY.md`。
- **短期上下文按 `session_scope` 严格隔离**：每个对话流（如 `dm:feishu:ou_xxx`、`room:<room_id>`、`desktop:<session_id>`、`heartbeat`、`routine:<id>`）拥有独立会话上下文与 Runtime `resume_session_id`，**严禁**将 A 群或私聊的未公开原始对话直接泄露到 B 群。
- **跨群写入保护**：在外部多人飞书群中，默认禁止 Bot 将群内非授权用户的言论无审核写入主人私有 `USER.md` / `MEMORY.md`（可通过 `memory_write_policy` 细粒度控制：`trusted_only` / `manual_confirm` / `open`）。

### 3.3 灵活可组合的 `bot.toml` 声明式配置 Schema

```toml
schema = "zeroflow-bot/v1"
id = "release-buddy"                 # 用户自定义唯一 slug（^[a-z0-9][a-z0-9_-]*$）
name = "发布跟进助手"
description = "用户自定义说明，无任何内置角色限制"
enabled = true
tags = ["发布", "跨项目"]            # 自由标签，仅用于检索与分组展示

# 1. 执行配置：完全复用 zeroflow:runtime@2.0.0 插件，支持按场景覆写
[execution]
runtime_id = "codex"                 # 默认 Runtime（可填任意已启用插件 ID）
model = "default"                    # 默认模型（UI 展示时统一走 runtimeDisplay.ts 友好名）
reasoning_effort = "medium"
fallback_runtimes = ["claude"]       # 可选：主 Runtime 不可用或配额不足时顺延回退
working_dir_mode = "bot_home"        # bot_home | workspace:<id> | custom:<path>
max_concurrent_runs = 2              # 并发会话上限，防止同时唤醒打爆本机资源

[execution.profiles.interactive]     # 私聊 / 桌面端实时对话
reasoning_effort = "high"

[execution.profiles.heartbeat]       # 轻量周期自检（可切到更快/更便宜的本地或轻量模型）
runtime_id = "opencode"
model = "fast-model"
reasoning_effort = "low"

[execution.profiles.group_triage]    # 群聊路由判定与短回复
reasoning_effort = "low"

[execution.profiles.background]      # 后台长分析 / 优化提案 / 定时例程
reasoning_effort = "high"

# 2. 灵活工作模式：以下 4 类触发方式相互正交，用户可任意开关组合
[work_mode]
reactive = true                      # 被动响应（私聊、桌面端消息、群内触发）
quiet_hours = ["23:00-08:00"]        # 静默时段（非 P0 事件仅记账不主动打扰）
response_style = "concise"           # 自由风格标记（供 Prompt 注入参考，无硬逻辑限制）
memory_write_policy = "trusted_only" # trusted_only | manual_confirm | open

[work_mode.heartbeat]
enabled = true
interval_secs = 900                  # 15 分钟自检一次
checklist_file = "HEARTBEAT.md"
silence_token = "HEARTBEAT_OK"       # 无异常时返回该标记，零消息打扰
max_daily_nudges = 12                # 防打扰日上限

[[work_mode.event_triggers]]
id = "watch-gates"
source = "zeroflow_event"            # zeroflow_event | action_item | channel_event
events = ["approval_requested", "review_requested", "node_blocked", "flow_failed"]
action_prompt = "整理上下文与可选方案，按绑定通道投递给责任人或记录待办"
cooldown_secs = 60

[[work_mode.routines]]
id = "weekly-review"
cron = "0 18 * * 5"
timezone = "Asia/Shanghai"
prompt = "汇总本周绑定的工作流返工热点、未闭环行动项与可行的 RSI 改进草案"
deliver_to = ["desktop", "channel:feishu-ops:oc_xxxx"]
profile = "background"

# 3. 作用域与权限（物理硬护栏，不靠 Prompt 祈祷）
[scopes]
workspaces = ["*"]                   # "*" 或具体 workspace_id 白名单
workflows = ["*"]                    # "*" 或具体 workflow_id 白名单
allow_shell_in_bot_home = false      # 仅控 bot_home 目录内 Shell；重型任务应下沉工作流
extra_skills = []                    # 额外挂载的用户共享 Skills
extra_mcps = []                      # 额外挂载的第三方 MCP Server ID

[autonomy]
# 按操作原子配置：allow | confirm | deny（L3 安全底线始终强制 confirm 或 deny）
read_state = "allow"
write_memory = "allow"
manage_action_items = "allow"
start_plain_chat = "allow"
start_workflow = "confirm"
steer_workflow = "confirm"
submit_approval = "confirm"
propose_workflow_edit = "allow"
publish_workflow_edit = "confirm"
create_room = "allow"
create_external_group = "confirm"
send_external_message = "confirm"
invite_external_member = "confirm"
delegate_to_bot = "allow"
delete_resources = "deny"

# 4. 群聊参与策略
[group_policy]
respond_when = "mention_or_delegate" # mention_only | mention_or_delegate | assigned_topics | open
topics = []                          # assigned_topics 模式下匹配的语义主题提示
allow_delegate_out = true
allow_delegate_in = true
max_bot_hops = 3                     # 防多 Bot 互相接力死循环硬上限
allow_create_group = true

# 5. 工作流绑定（0 条 / 1 条 / N 条自由组合）
[[workflow_bindings]]
workflow_id = "superpowers/feature-delivery"
mode = "trigger"                     # trigger | supervisor | optimizer
workspace_id = "ws_zeroflow"
description = "用户要求开发或交付新功能时发起"
auto_create_room = false

[[workflow_bindings]]
workflow_id = "*"
mode = "supervisor"
events = ["approval_requested", "flow_failed", "node_blocked"]
notify_target = "channel:feishu-main:oc_xxxx"

# 6. 外部通道账号绑定（可绑定 0 个、1 个或多个独立飞书机器人）
[[channel_bindings]]
account_id = "feishu-main"           # 对应 channel_accounts 表中的独立飞书 App
dm_policy = "pairing"                # pairing | allowlist | open | disabled
group_policy = "allowlist"           # allowlist | open | disabled
require_mention_in_group = true
ignore_mention_all = true
allowed_chats = ["oc_xxxx"]
allowed_users = []                   # 空数组配合 pairing 批准列表生效
```

> **灵活性保障**：没有任何字段强迫用户填写特定角色；只想要一个「纯本地私聊知识助手」时，`channel_bindings` 与 `workflow_bindings` 均可为空、`heartbeat.enabled = false`；想要一个「24 小时盯着飞书群和 3 条流水线的值守助手」时，只需打开相应触发器并绑定对应飞书机器人账号即可。

---

## 4. 控制面能力集、行动项引擎与工作流全链路协同

### 4.1 高内聚正交控制面（对齐 ADR-010）

ZeroFlow 现有 [protocol.rs](../../crates/zf-workbench/src/protocol.rs) 暴露了 131 个细粒度 RPC 方法。**禁止**将 131 个 RPC 原样倾倒进 Bot 上下文窗口。参照 [ADR-010](../adr/ADR-010-CLI优先编排与极简UIMCP及目标交付件闭环.md) 的 CLI 优先原则，为 Bot 提供高内聚的 **`zf ctl` CLI 主干**（以及供需要强卡片反馈时使用的极简 `zeroflow-ui` MCP），聚合为 5 组正交能力：

| 能力组 | Bot 侧工具/命令 | 映射底层 `WorkbenchBackend::svc_*` / `zf-bot` 能力 | 风险等级 |
| --- | --- | --- | --- |
| **1. 全局态势感知** | `zf ctl overview`、`flows`、`inspect-flow`、`read-artifact`、`health` | `list_workspaces`、`list_all_flows_overview`、`get_flow_detail`、`get_artifact_content`、`list_watchdog_health`、`list_workspace_worktrees` | **L0 只读** |
| **2. 工作流发起与推进** | `zf ctl start-flow`、`start-chat`、`steer-flow`、`rework`、`recover`、`approval` | `start_flow`、`start_plain_chat`、`chat_orchestrator`、`trigger_rework`、`recover_flow`、`list_approvals`、`submit_approval`、`reply_review_thread` | **L1–L2** |
| **3. 工作流优化与进化** | `zf ctl metrics`、`audit`、`propose-edit`、`validate-yaml`、`rsi`、`eval` | `get_metrics_summary`、`get_fleet_audit`、`studio_copilot_generate`、`validate_workflow_yaml`、`list_rsi_proposals`、`transition_rsi_proposal`、`run_eval_suite` | **L0–L2** |
| **4. 行动项与日程例程** | `zf action add/list/update/done/snooze`、`zf bot routine` | `zf-bot` 原生 `ActionItemStore` & `RoutineScheduler` | **L1** |
| **5. 群聊、委托与通道** | `zf room create/invite/send/archive`、`zf ctl delegate`、`zf ctl send-card` | `zf-bot` `RoomManager` & `ChannelGateway`（`zeroflow:channel`） | **L1–L2** |

### 4.2 `BotPolicyGuard` 四级风险护栏

所有来自 Bot 的控制面调用**必须**经由宿主 Rust 侧 `BotPolicyGuard` 确定性校验（校验 `scopes`、`autonomy` 与操作风险级别），并完整写入 `bot_audit_logs`：

- **L0 只读**：查询工作区、工作流、交付件、健康状态、指标、RSI 提案、行动项列表。默认 `allow`。
- **L1 低风险内部写**：读写自身授权记忆、创建/更新/关闭行动项、发起只读分析或普通对话、发送站内提醒。按配置自动 `allow`。
- **L2 运行态变更与外部协同**：启动带代码改动的工作流、向运行中流注入指示（`steer_flow`）、代提交审批/评审裁决、发布修改后的工作流 YAML、合并 Worktree、**调用飞书 API 建群/拉人/向他人发消息**。默认 `confirm`（向主人桌面端与绑定飞书私聊同步发出确认卡片，按配置可对特定范围授权 `allow`）。
- **L3 破坏性与安全底线**：删除工作区/工作流记录、修改 `security_floor`、越过 `scopes` 白名单访问未授权项目、修改其他 Bot 的 `autonomy` 越权。**硬禁止静默放行**，必须人工显式确认或 `deny`。

### 4.3 一等 `ActionItem`（行动项与承诺跟踪引擎）

`ActionItem` 是 Bot 跨会话、跨工作流、跨群聊持续推进事情的持久化脊柱：

- **核心字段**：`id`、`title`、`description`、`priority`（`p0` / `p1` / `p2` / `p3`）、`status`（`open` / `in_progress` / `waiting_human` / `waiting_external` / `done` / `cancelled`）、`owner_kind`（`human` / `bot`）、`owner_ref`（飞书 `open_id` 或 `bot_id`）、`creator_bot_id`、`source`（`chat_extracted` / `flow_gate` / `review_blocker` / `heartbeat` / `manual`）、`linked_workspace_id`、`linked_flow_id`、`linked_room_id`、`linked_external_chat_id`、`due_at`、`next_followup_at`、`followup_policy_json`、`last_nudged_at`。
- **状态自动联动**：
  - 当工作流产生 `approval_requested` / `review_requested` 时，订阅器自动幂等生成关联 `ActionItem`（`status = waiting_human`）；
  - 当人类在桌面端或飞书卡片完成审批后，对应 `ActionItem` 自动流转为 `done`，无需人工再次勾选；
  - 当 Bot 在对话或群聊中识别到明确待办承诺（如“明天上午把压测报告发我”），经策略检查后创建 `ActionItem` 并排定 `next_followup_at`。
- **主动推进节奏**：`RoutineScheduler` 按每个 Bot 的 `heartbeat.interval_secs` 在隔离轻量会话（`profiles.heartbeat`）中扫描到期/临期/长期停滞的 `ActionItem` 与异常 `Flow`；若无须介入则输出 `HEARTBEAT_OK` 保持安静；若发现阻塞则按 `quiet_hours` 与 `max_daily_nudges` 控制发出精简推进提醒，或对授权范围内的非破坏性异常先执行自愈（如 `recover_flow`）再汇报结果。

### 4.4 五大核心业务闭环

1. **任务推进闭环**：用户抛出模糊目标 → Bot 结合 `MEMORY.md` 与当前态势拆解 → 简单事务直接处理并记账；需要多阶段交付的事务启动工作流或建群推进 → 持续盯进度直至验收交付。
2. **行动项追踪闭环**：自动采集（审批门禁 / Blocker 批注 / 对话承诺）→ 定时 Heartbeat 巡检与催办 → 跨渠道同步结果 → 审批完成或交付达成时自动消项。
3. **工作流优化闭环**：Bot（通常通过 `mode = "optimizer"` 绑定）读取目标工作流的 `metrics`、`incidents`、`rsi_proposals` → 调用 `studio_copilot_generate` 生成 `.zf.yaml` 改进草案 → 强制跑 `zf wf lint` + `zf wf dry-run`（及可选 `run_eval_suite`）→ 将结构化 Diff 与量化证据卡片推送给人类 → 确认后发布新版本（支持回滚）。
4. **发起工作流对话与绑定工作流**：支持 3 种正交绑定——`trigger`（按意图/命令发起并内嵌实时进度卡，后续可直接对话透传 `steer_flow`）、`supervisor`（订阅事件流并推送卡片）、`optimizer`（定期体检与提出优化提案）；同时允许用户不预绑任何工作流，临时指令随时发起。
5. **审批与提问双端同步闭环**：工作流触发 `zf_ask` / `zf_permission_request` → `ApprovalHub` 广播事件 → 监听 Bot 将其渲染为飞书交互卡片（带选项按钮与上下文摘要）→ 用户在飞书点击或桌面端点击 → 均写入同一个 `submit_approval` 入口 → 另一端卡片实时更新为「已由 <人> 于 <时间> 处理」，彻底杜绝双端状态撕裂。

---

## 5. 全双工 IM 通道契约（`zeroflow:channel@1.0.0`）与多飞书机器人架构

### 5.1 ZPF 通道插件契约草案

在 [zeroflow.wit](../../contracts/zeroflow.wit) 中新增 `zeroflow:channel@1.0.0` 包，保持与现有 `zeroflow:runtime@2.0.0` / `zeroflow:notifier@1.0.0` 一致的强类型插件风格：

```wit
package zeroflow:channel@1.0.0 {
  interface types {
    enum chat-kind {
      direct,
      group,
      thread,
    }

    record channel-capabilities {
      supports-long-connection: bool,    // 如飞书 WS 长连接 / Slack Socket Mode
      supports-interactive-cards: bool,  // 交互卡片与按钮回调
      supports-streaming-update: bool,   // 原地流式更新消息或卡片
      supports-group-management: bool,   // 主动建群、拉人、踢人、改群名、归档
      supports-user-lookup: bool,        // 按姓名/邮箱检索用户 ID
      supports-file-transfer: bool,
      supports-multi-bot-in-group: bool, // 同一群内允许拉入多个独立机器人账号
    }

    record mention-target {
      id: string,                        // 外部用户或机器人 ID
      name: option<string>,
      is-bot: bool,
      is-all: bool,
    }

    record inbound-event {
      event-id: string,                  // 平台全局唯一事件 ID（用于幂等去重）
      account-id: string,                // 收到该事件的本地 ChannelAccount ID
      channel-kind: string,              // "feishu" | "dingtalk" | "wecom" | "slack" ...
      chat-id: string,                   // 外部群 ID（如 oc_xxx）或私聊会话 ID
      message-id: option<string>,        // 外部消息 ID（多机器人同群汇聚去重键）
      chat-kind: chat-kind,
      sender-id: string,
      sender-name: option<string>,
      sender-is-bot: bool,               // 识别平台内机器人发消息（防回声死循环关键字段）
      mentions: list<mention-target>,
      text: string,
      attachments: list<string>,
      card-action-json: option<string>,  // 审批卡片按钮回调载荷
      reply-to-message-id: option<string>,
      timestamp-ms: u64,
    }

    record user-summary {
      external-id: string,
      display-name: string,
      email: option<string>,
      department: option<string>,
    }

    record connection-status {
      account-id: string,
      connected: bool,
      bot-external-id: option<string>,   // 该账号在平台的 Bot 唯一 ID（如飞书 app open_id）
      bot-display-name: option<string>,
      last-error: option<string>,
      updated-at-ms: u64,
    }
  }

  interface adapter {
    use types.{channel-capabilities, inbound-event, user-summary, connection-status};

    capabilities: func() -> channel-capabilities;

    /// 创建独立账号长连接会话（每个飞书 App 独立调用一次，彼此隔离）。
    resource channel-session {
      events: func() -> stream<inbound-event>;
      status: func() -> connection-status;
      disconnect: func() -> result<_, string>;
    }

    connect: func(account-id: string, config-json: string) -> result<own<channel-session>, string>;

    send-message: func(account-id: string, chat-id: string, content-json: string) -> result<string, string>;
    update-message: func(account-id: string, message-id: string, content-json: string) -> result<_, string>;
    reply-message: func(account-id: string, reply-to-message-id: string, content-json: string) -> result<string, string>;

    create-group: func(account-id: string, name: string, member-ids: list<string>, bot-app-ids: list<string>, description: option<string>) -> result<string, string>;
    manage-group-members: func(account-id: string, chat-id: string, add-user-ids: list<string>, add-bot-app-ids: list<string>, remove-ids: list<string>) -> result<_, string>;
    archive-group: func(account-id: string, chat-id: string) -> result<_, string>;

    lookup-users: func(account-id: string, query: string) -> result<list<user-summary>, string>;
  }
}
```

### 5.2 `plugins/zf-channel-feishu` 多飞书机器人连接池架构

为满足**「多个 Bot 绑定多个独立飞书机器人」**的核心需求，`ChannelGateway` 与 `zf-channel-feishu` 采用 **按账号隔离的多连接池** 设计：

1. **一账号一连接（`ChannelAccount`）**：
   - 每个飞书自建应用在 `channel_accounts` 中登记为独立账号（如 `feishu-alpha`、`feishu-reviewer`、`feishu-ops`），各自保存独立的 `app_id`、加密托管的 `app_secret`（或引用系统密钥库/环境变量）、区域（飞书中国 `feishu` / 国际 `lark`）、`transport`（默认 `websocket` 长连接，可选 `webhook`）。
   - 插件为每个启用的账号维护独立的 WebSocket 长连接协程、`tenant_access_token` 内存缓存（自动提前续期）与指数退避重连状态机；**单个飞书账号断线或凭据失效绝不影响其他账号在线**。
   - **默认建议 1-to-1 绑定**：每个 Bot 绑定 1 个专属飞书机器人（独立头像、独立昵称、独立 `@mention` 触发），同时数据结构也允许一个 Bot 绑定多个飞书账号，或在单账号下作为**兜底代理模式**携带 `【<Bot 名>】` 卡片头回复。
2. **安全访问控制默认值**：
   - **私聊（`dm_policy`）**：默认 `pairing`——陌生飞书用户首次私聊时，Bot 不直接执行推理，而是返回 6 位一次性配对码并写入 `channel_pairings`；主人在桌面端或执行 `zf channel pairing approve <code>` 后建立信任。
   - **群聊（`group_policy`）**：默认 `allowlist` + `require_mention_in_group = true` + `ignore_mention_all = true`（过滤 `@all` / `_all` 全员广播，防止群公告误触发全员机器人）。
3. **消息可靠性**：
   - 按 `event_id` 持久化幂等去重（TTL 保留）；
   - 按 `(account_id, chat_id)` 或 `room_id` 维护每群 FIFO 串行调度队列，避免飞书重试与并发发言打乱因果顺序；
   - 流式卡片更新节流（如 300ms 合并一次 `PATCH`），防止触发飞书 API 频控（HTTP 429）。
4. **飞书开放平台最小权限清单**：
   - 长连接订阅事件：`im.message.receive_v1`、`card.action.trigger`、`im.chat.member.bot.added_v1`、`im.chat.member.user.added_v1`；
   - 最小 API 权限：`im:message`、`im:message:send_as_bot`、`im:chat`（建群与管理成员）、`contact:user.base:readonly`（按姓名/邮箱查人）、可选 `cardkit:card:write`（流式卡片更新）。
   - **明确共存关系**：现有 [notifier.rs](../../crates/zf-workbench/src/notifier.rs) 保留用于无自建应用的轻量群 Webhook 单向告警；`zf-channel-feishu` 承担全双工交互、审批回调、多机器人入群与真实拉群。

---

## 6. 站内多 Bot 群聊与飞书真实拉群协同（`CollaborationRoom`）

### 6.1 统一群聊抽象与共享黑板

所有群聊无论是否绑定外部飞书群，均以 ZeroFlow 本地的 **`CollaborationRoom`** 为统一真相源：

- **群成员**：可同时包含人类成员（桌面端用户 / 飞书 `open_id`）与多个任意自定义 Bot（`bot_id`）。
- **外部桥接绑定（可选）**：一个 Room 可绑定 0 或 1 个外部群（如 `feishu:oc_xxxx`），并记录该群内每个 Bot 对应的飞书 `account_id`（以及主建群/主发卡负责人账号 `primary_account_id`）。
- **群共享黑板（Blackboard）**：结构化保存当前群的精简公共上下文（议题目标、关联 `flow_id` 列表、活跃群 `ActionItem` 摘要、关键交付件指针）。每个 Bot 在群内发言时组装的上下文为：`自身 SOUL/USER/POLICY/MEMORY` + `Blackboard` + `近期群消息窗口`（受 Token 预算保护），避免上下文膨胀与交叉泄密。

### 6.2 多飞书机器人真实拉群端到端时序图

```mermaid
sequenceDiagram
    actor User as 用户（飞书私聊或桌面端）
    participant BotA as Bot A（绑定飞书 App-A）
    participant Guard as BotPolicyGuard
    participant Room as RoomModerator / Store
    participant Feishu as zf-channel-feishu
    actor Colleague as 同事（张三/李四）
    participant BotB as Bot B（绑定飞书 App-B）

    User->>BotA: "拉个群推进支付重构，拉上张三、李四和 Bot B，并绑定支付重构流"
    BotA->>Feishu: lookup_users("张三"), lookup_users("李四")
    Feishu-->>BotA: 返回候选 open_id 列表
    BotA->>Guard: 申请 create_external_group（含群名、拟拉成员、App-A/App-B）
    Guard-->>User: 发送 L2 确认卡片（展示群名、人员与机器人清单）
    User->>Guard: 点击「批准创建」
    Guard-->>BotA: 授权通过
    BotA->>Feishu: create_group(account=App-A, members=[User,张三,李四], bot_app_ids=[App-B])
    Feishu-->>BotA: 返回 feishu_chat_id = oc_pay_refactor
    BotA->>Room: 创建 CollaborationRoom 并双向绑定 oc_pay_refactor + 绑定目标 Flow
    Room->>Feishu: 以 App-A 发送开场置顶卡片（目标、绑定流状态、初始行动项）
    Feishu-->>Colleague: 群内收到开场卡片与 @说明

    Note over Colleague,BotB: 同事在飞书群内 @Bot-B 询问风险评审
    Colleague->>Feishu: "@Bot-B 帮我看下这个改动有哪些回滚风险？"
    Feishu-->>Room: App-A 与 App-B 均收到同条 im.message.receive_v1 (msg_id=om_123)
    Room->>Room: 按 (feishu, oc_pay_refactor, om_123) 全局去重，仅保留 1 份逻辑事件
    Room->>BotB: 命中 @Bot-B 路由，派发至 Bot B（独立会话 scope=room:<id>）
    BotB->>Feishu: 通过自己的 App-B 以独立头像直接回复（标记消息来源 BotB）
```

> **多机器人建群权限兜底说明**：在飞书开放平台中，如果某企业租户策略或 `create_group` 调用时部分 `bot_app_id` 未能直接随建群接口加入（例如跨可见范围未授权），插件**必须**诚实返回部分成功状态，并在群内/确认卡上提示未入群的机器人应用清单及管理员放开可见范围指引，同时可临时由主 Bot 代为以角色卡片头转述其产出，不静默吞错。

### 6.3 `RoomModerator` 四大防乱套机制（关键工程红线）

当多个独立飞书机器人同时存在于同一个飞书群时，**最严重的工程陷阱**是“一条群消息被 N 个 WebSocket 收到 N 次，导致重复触发、互相 `@` 无限刷屏”。`RoomModerator` **必须**强制落实以下 4 道防线：

1. **同群入站全局汇聚去重（必做）**：
   - 每个飞书账号的 WS 收到 `im.message.receive_v1` 后，**禁止**直接各自唤醒自己的 Bot；统一送入 `RoomModerator` 的 `inbound_dedup` 汇聚层。
   - 去重键：`dedup_key = (channel_kind, external_chat_id, external_message_id)`（若无 `external_message_id` 则退化为 `event_id`）。
   - 先到达的首份事件完成一次持久化占位与 `mentions` 归一（结合各账号已知的 `bot_external_id` 映射回内部 `bot_id`），后续到达的重复副本直接丢弃并仅用于补全缺失的 `mention` 别名信息。
2. **外部回声拦截（Echo Suppression）**：
   - 宿主发出每条 Bot 消息后，立刻将其返回的 `outbound_message_id` 与 `(account_id, bot_external_id)` 登记进已知己方消息表。
   - 当其他机器人账号从飞书群收到该条消息的回推事件时（或 `sender_is_bot == true` 且属于本 `daemon` 托管的账号集合），**一律禁止**再次作为普通人类消息触发路由，杜绝“A 说话 → B 当成新消息回话 → A 又回话”的回声风暴。
3. **显式委托与 `max_bot_hops` 跳数硬上限**：
   - 站内多 Bot 之间允许通过显式 `delegate_to_bot(target_bot_id, brief, hop_depth + 1)` 接力协作；
   - 人类每次发言重置 `hop_depth = 0`，每次 Bot → Bot 委托递增 `hop_depth`；一旦达到 `min(room.max_bot_hops, target_bot.max_bot_hops)`（默认 `3`），引擎**硬拒绝**继续自动委托，将当前结论收敛后交还人类决策。
4. **精准路由策略**：
   - 若消息显式 `@` 了某一个或多个受托管 Bot → 仅路由给被 `@` 的 Bot（并发或按顺序执行）；
   - 若未显式 `@` 任何 Bot → 仅当该 Room 设为自由模式且存在 `respond_when = "assigned_topics" | "open"` 的 Bot 时，由 Room 指定的单一路由 Bot（或轻量分诊规则）决定谁响应，**禁止**群内所有 Bot 抢答。

---

## 7. 完整 CLI 管理规范（Agent-First & 运维友好）

所有新增命令均挂接在 `zf` CLI 之下（见 [crates/zf-cli/src/main.rs](../../crates/zf-cli/src/main.rs)），统一支持 `--format text|json`（机器友好输出）与确定性退出码（`0` 成功 / `1` 一般错误 / `2` 参数错误 / `3` 策略拦截或待人工确认 / `4` 资源不存在 / `5` daemon 不可达），默认通过本地 IPC 实时调用 `zf daemon`。

### 7.1 `zf daemon`（守护进程管理）

```bash
zf daemon start [--foreground | --background]   # 启动守护进程
zf daemon stop                                   # 优雅关停
zf daemon restart                                # 重启（保留全部配置与持久化状态）
zf daemon status [--json]                        # 查看 PID、运行时长、IPC 端点、在线通道与活跃 Bot 数
zf daemon logs [--follow] [--tail 100]           # 查看守护进程日志
zf daemon install-service                        # 注册系统开机自启服务（launchd / systemd / Task Scheduler）
zf daemon uninstall-service                      # 移除系统服务
```

### 7.2 `zf bot`（完全自由的 Bot 全生命周期管理）

```bash
zf bot create <bot-id> --name <name> [--runtime <rt>] [--model <m>] [--from-file bot.toml]
zf bot list [--tag <tag>] [--enabled-only] [--json]
zf bot show <bot-id> [--json]                    # 查看完整解析配置、运行态与绑定关系
zf bot edit <bot-id> [--open | --set key=val]    # 直接编辑 bot.toml 或单项 patch（自动校验）
zf bot clone <src-bot-id> <new-bot-id> [--name <name>]
zf bot delete <bot-id> [--purge-memory]          # 默认保留记忆归档，--purge-memory 彻底清理
zf bot enable <bot-id>
zf bot disable <bot-id>

# 灵活工作模式与例程配置（随时可改，无需重启 daemon）
zf bot mode set <bot-id> [--reactive true|false] [--heartbeat-interval 900s|off] [--quiet-hours 23:00-08:00]
zf bot routine add <bot-id> --id <rid> --cron "0 18 * * 5" --prompt "..." [--deliver-to target]
zf bot routine list <bot-id>
zf bot routine remove <bot-id> <rid>

# 工作流与外部通道动态绑定 / 解绑
zf bot bind-workflow <bot-id> --workflow <id|*> --mode trigger|supervisor|optimizer [--workspace <ws>] [--auto-room]
zf bot unbind-workflow <bot-id> --binding-id <id>
zf bot bind-channel <bot-id> --account <account-id> [--dm-policy pairing|allowlist|open|disabled] [--group-policy allowlist|open|disabled]
zf bot unbind-channel <bot-id> --account <account-id>

# 透明记忆管理与交互调试
zf bot memory list <bot-id>
zf bot memory read <bot-id> <SOUL.md|USER.md|POLICY.md|MEMORY.md|HEARTBEAT.md>
zf bot memory write <bot-id> <file> --content-file <path>
zf bot chat <bot-id> "<message>" [--session <sid>]
zf bot run-heartbeat <bot-id>                    # 手动立即触发一次自检用于调试
zf bot audit <bot-id> [--limit 50]               # 查看 Bot 动作审计日志
```

### 7.3 `zf channel`（多通道账号与配对管理）

```bash
zf channel account add <account-id> --kind feishu --app-id <id> --app-secret-env <ENV> [--region feishu|lark]
zf channel account list [--json]
zf channel account test <account-id>             # 校验凭据与最小权限是否齐全
zf channel account connect <account-id>
zf channel account disconnect <account-id>
zf channel account remove <account-id>

zf channel pairing list [--pending] [--json]
zf channel pairing approve <code>                # 批准陌生飞书用户私聊配对
zf channel pairing reject <code>
```

### 7.4 `zf room`（群聊与飞书真实拉群管理）

```bash
zf room create --name "<群名>" --bots <b1,b2> [--external-account <acc-id> --members <id1,id2>] [--bind-flow <flow-id>]
zf room list [--archived] [--json]
zf room show <room-id> [--json]
zf room invite <room-id> [--bots <b3>] [--members <id3>]
zf room kick <room-id> [--bots <b3>] [--members <id3>]
zf room bind-external <room-id> --account <acc-id> --chat-id <oc_xxx>
zf room send <room-id> "<message>" [--as-bot <bot-id>]
zf room archive <room-id> [--archive-external]
```

### 7.5 `zf action`（行动项跟踪管理）

```bash
zf action add --title "<标题>" [--owner bot:<id>|human:<id>] [--priority p0|p1|p2|p3] [--due <iso>] [--flow <flow-id>] [--room <room-id>]
zf action list [--status open|in_progress|waiting_human|done] [--owner <ref>] [--flow <flow-id>] [--json]
zf action update <action-id> [--status <s>] [--due <iso>] [--note "<备注>"]
zf action done <action-id> [--summary "<完成说明>"]
zf action snooze <action-id> --until <duration|iso>
```

---

## 8. 数据模型、工程模块布局、桌面端 UI 与分阶段路线图

### 8.1 SQLite 新增核心表清单（落盘于宿主 `desktop.db`）

| 表名 | 核心职责与关键字段 |
| --- | --- |
| `bots` | Bot 元数据与主索引：`id` PK、`name`、`description`、`enabled`、`tags_json`、`runtime_id`、`model`、`config_path`、`config_hash`、`created_at`、`updated_at`（完整配置真相源同步保留于 `bot.toml`） |
| `channel_accounts` | 多外部 IM 账号配置与状态：`id` PK、`kind`、`display_name`、`region`、`transport`、`app_id`、`secret_ref`、`bot_external_id`、`enabled`、`status`、`last_error`、`updated_at` |
| `bot_channel_bindings` | Bot ↔ 通道账号多对多绑定：`id` PK、`bot_id` FK、`account_id` FK、`dm_policy`、`group_policy`、`require_mention`、`ignore_mention_all`、`allowed_chats_json`、`allowed_users_json`、`is_primary` |
| `bot_workflow_bindings` | Bot ↔ 工作流声明式绑定：`id` PK、`bot_id` FK、`workflow_id`、`workspace_id`、`mode`（`trigger`/`supervisor`/`optimizer`）、`events_json`、`schedule_cron`、`notify_target`、`auto_create_room`、`enabled` |
| `collaboration_rooms` | 统一协作群聊主表：`id` PK、`name`、`topic`、`blackboard_json`、`primary_bot_id`、`external_channel_kind`、`external_account_id`、`external_chat_id`、`max_bot_hops`、`archived`、`created_at` |
| `room_members` | 群成员映射：`room_id` FK、`member_kind`（`human`/`bot`）、`member_id`、`external_id`、`bound_account_id`、`joined_at` |
| `room_messages` | 统一群消息流水：`id` PK、`room_id` FK、`sender_kind`、`sender_id`、`external_message_id`、`reply_to_id`、`hop_depth`、`content_json`、`card_state_json`、`created_at` |
| `action_items` | 一等行动项账本：`id` PK、`title`、`description`、`priority`、`status`、`owner_kind`、`owner_ref`、`creator_bot_id`、`source`、`linked_workspace_id`、`linked_flow_id`、`linked_room_id`、`linked_external_chat_id`、`due_at`、`next_followup_at`、`last_nudged_at` |
| `bot_routines` | 定时例程与事件触发执行记录：`id` PK、`bot_id` FK、`routine_key`、`cron_expr`、`timezone`、`enabled`、`last_run_at`、`next_run_at`、`last_status` |
| `bot_audit_logs` | Bot 全量动作审计：`id` PK、`bot_id` FK、`action`、`risk_level`、`decision`（`allow`/`confirm_approved`/`confirm_rejected`/`deny`）、`target_ref`、`payload_summary`、`created_at` |
| `channel_pairings` | 陌生私聊配对审批表：`code` PK、`account_id` FK、`external_user_id`、`display_name`、`status`（`pending`/`approved`/`rejected`）、`expires_at`、`created_at` |
| `inbound_dedup` | 多机器人同群入站全局去重表：`dedup_key` PK、`channel_kind`、`external_chat_id`、`external_message_id`、`first_account_id`、`resolved_room_id`、`mentions_json`、`created_at` |

### 8.2 Workspace 工程模块布局

```text
crates/
├── zf-contracts/          # 新增 Bot / Room / ActionItem / Channel 契约数据结构
├── zf-store/              # 新增 12 张表 Schema 迁移与 CRUD 仓储接口
├── zf-host/               # ZPF 注册新增 zeroflow:channel@1.0.0 契约宿主胶水
├── zf-bot/         [新增] # BotRegistry、记忆读写、BotPolicyGuard、ActionItemStore、
│                          # RoutineScheduler（Heartbeat/Cron/Event）、RoomModerator、
│                          # ControlPlane 聚合执行器、ChannelGateway
├── zf-workbench/          # 新增 daemon 模块（锁、UDS/SID Named Pipe 多路复用监听）、
│                          # protocol.rs 注册 bot/room/channel/action RPC 方法并转发至 zf-bot
└── zf-cli/                # 新增 zf daemon / bot / channel / room / action / ctl 子命令
plugins/
└── zf-channel-feishu/ [新增] # 实现 zeroflow:channel@1.0.0（多飞书 App 独立 WS 连接池、
                              # 交互卡片、建群拉人、查人、配对与频控保护）
contracts/
└── zeroflow.wit           # 追加 zeroflow:channel@1.0.0 接口定义
apps/desktop/              # 新增「助手」一级全贴边工作台视图、设置页「IM 通道与配对」卡片、
                           # 顶栏/侧栏 zf daemon 连接状态指示与托盘/自动拉起托管
```

### 8.3 桌面端 UI 规划（严格遵循 [AGENTS.md](../../AGENTS.md) 规范）

1. **新增一级导航「助手（Assistants）」——全贴边无缝工作台布局**（复用 `FlowDetailView` 精密三栏质感与 `0px` 净宽 `.zf-codex-resizer`）：
   - **左栏（名录）**：用户自由创建的 Bot 列表（无固定分类锁死，支持按标签筛选）、协作群聊 `CollaborationRoom` 列表（显示外部飞书桥接标识与未闭环行动项计数）、顶部 `+ 新建助手` 与 `+ 拉群`。
   - **中栏（主对话舞台）**：直接复用 `MessagesTimeline`、`ChatComposer` 与 `InlineApprovalDock`，内嵌渲染**工作流进度卡、行动项变更卡、双端审批卡、群内多 Bot 独立标识与委托链折叠卡**。
   - **右栏（可折叠上下文侧板）**：
     - **工作模式与配置**：可视化勾选/开关 `reactive` / `event_triggers` / `heartbeat` / `routines`、按场景覆写 Runtime 与模型（**强制**经 [runtimeDisplay.ts](../../apps/desktop/src/utils/runtimeDisplay.ts) 解析友好展示名）、调节 `autonomy` 权限矩阵；
     - **行动项**：当前 Bot 或群聊关联的 `ActionItem` 列表与快速操作；
     - **绑定**：工作流绑定（`trigger` / `supervisor` / `optimizer`）与飞书机器人账号绑定管理；
     - **记忆**：在线阅读与编辑 `SOUL.md` / `USER.md` / `POLICY.md` / `MEMORY.md` / `HEARTBEAT.md`。
2. **设置页新增「IM 通道与配对」——独立圆角卡片页**（保持 `8px` 外留白与 `8px` 间距）：
   - 集中管理多个飞书机器人账号（添加、连通性测试、WS 在线状态、绑定的 Bot、重新连接）；
   - 集中审批陌生用户私聊配对码（`channel_pairings`）；
   - 与运维台的轻量单向 Webhook 告警清晰区分，各自标注职责。
3. **全局 `zf daemon` 状态指示**：在侧栏底部或顶栏克制展示守护进程连接状态（已连接 / 自动拉起中 / 离线），支持点击查看诊断信息与一键启停。

### 8.4 分阶段实施路线图（M1 → M4）

| 里程碑 | 核心交付范围 | 验收标准 |
| --- | --- | --- |
| **M1 · `zf daemon` + 自由 Bot 底座 + CLI** | 1. 实现 `zf daemon`（单例锁、Unix `0600` Socket / Windows SID DACL Named Pipe、多路 `WireMessage` 复用、桌面端自动拉起且 Windows 无黑框）<br>2. 创建 `crates/zf-bot` 核心：可自由创建/克隆/编辑/删除 Bot、`$ZF_HOME/bots/<id>/` 透明记忆、`execution.profiles` 复用 Runtime 插件、`BotPolicyGuard` 四级护栏<br>3. 上线 `zf daemon` / `zf bot` / `zf ctl` 核心 CLI 与 `zeroflow-store` 数据表迁移 | 1. 关闭桌面窗口后 `zf daemon status` 仍健康在线，CLI 与桌面端可同时连接<br>2. 用 CLI 随意创建 2 个不同配置、不同工作模式的 Bot 并独立对话，零写死角色枚举 |
| **M2 · 多飞书机器人通道 + 审批双端同步** | 1. 在 `contracts/zeroflow.wit` 新增 `zeroflow:channel@1.0.0`<br>2. 实现 `plugins/zf-channel-feishu` 多账号独立 WS 长连接池、`pairing` 安全配对、流式卡片与交互按钮回调<br>3. 打通工作流 `zf_ask` / 审批卡片桌面端与飞书双端同步闭环<br>4. 桌面端上线「助手」视图基础版与设置页「IM 通道与配对」 | 1. 在 ZeroFlow 分别配置 2 个独立飞书 App 并绑定到 2 个自定义 Bot，均在线且互不干扰<br>2. 在飞书私聊 Bot 可查态势、发起工作流，工作流弹出审批卡后在飞书点击批准，桌面端实时同步且工作流继续跑通 |
| **M3 · 行动项 + 灵活主动推进 + 多 Bot 群聊与飞书拉群** | 1. 上线一等 `ActionItem` 引擎、自动消项、Heartbeat / Cron / Event Triggers 调度器<br>2. 实现 `CollaborationRoom` 与 `RoomModerator`（**多飞书机器人同群全局去重**、外部回声拦截、`max_bot_hops` 硬上限）<br>3. 飞书插件补齐 `lookup_users` / `create_group` / `manage_group_members` / `archive_group` 与双向群桥接 | 1. 一句话让 Bot 发起 L2 确认后拉起包含真实同事与 2 个独立飞书机器人的飞书群并绑定工作流<br>2. 群内 `@` 任意机器人仅该机器人回复 1 次（零重复回复、零互相回声死循环），阻塞自动产生行动项并在审批后自动消项 |
| **M4 · 工作流优化闭环 + 系统服务与生态扩展** | 1. 打通 `optimizer` 绑定与 Metrics / Incidents / RSI / Studio Copilot / `zf wf lint & dry-run` / Eval 全链路<br>2. 补齐 `zf daemon install-service`（launchd / systemd / Task Scheduler）与 SSH `zf serve --attach`<br>3. 按需扩展钉钉 / 企业微信 / Slack / Telegram 通道插件 | 1. Bot 可按自定义 Cron 周期生成带 Eval 证据的工作流优化草案卡片并经人批准发布<br>2. Mac Mini / Linux 服务器无头常驻 7×24 稳定运行 |

---

## 9. 风险与防护清单

| 风险项 | 影响 | 架构级防护措施 |
| --- | --- | --- |
| 多飞书机器人同群重复响应 / 回声风暴 | 严重刷屏、Token 失控 | `RoomModerator` 强约束 `(channel_kind, external_chat_id, external_message_id)` 全局去重 + 已发送消息回声抑制 + `max_bot_hops` 硬上限 |
| Bot 越权修改代码仓或误批高风险审批 | 安全与数据风险 | `BotPolicyGuard` 在宿主 Rust 确定性拦截，L2 默认确认、L3 硬禁止静默放行，全量动作写入 `bot_audit_logs` |
| 单机并发运行多个 BYOS Runtime CLI 打爆内存/配额 | 稳定性下降 | 每个 Bot 配 `max_concurrent_runs`，`ChannelGateway` 支持全局并发池上限与 `profiles.heartbeat` 轻量模型降本 |
| Windows 拉起 `zf daemon` 弹出黑框 | 桌面体验缺陷 | 严格遵循 `AGENTS.md` 红线：所有子进程拉起点统一设置 `CREATE_NO_WINDOW` |
| 外部飞书建群时企业租户未授权机器人可见范围 | 建群后缺少部分机器人 | 诚实返回部分成功状态与缺失机器人指引，不静默吞错 |

---

## 10. v8.0 落地交付清单与快速上手

### 10.1 核心交付路径（M1–M6）

| 模块 | 关键文件 | 核心职责 |
| --- | --- | --- |
| 声明式契约与存储 | `crates/zf-contracts/src/bot.rs`、`crates/zf-store/src/bot_store.rs` | `zeroflow-bot/v1` 配置解析校验、15 项原子动作 `BotAutonomyConfig`、`ActionItem`、`CollaborationRoom`、`bot_routines`、`bot_audit_logs`、`channel_pairings` 等 12 张表 |
| Bot 底座 | `crates/zf-bot/src/{registry,memory,policy,executor,channel,room,scheduler,event_triggers}.rs` | 自由 CRUD/克隆、`One-Memory-Per-Bot` 透明文件记忆、`BotPolicyGuard` 四级硬护栏、复用 `zeroflow:runtime@2.0.0`、`ZF_BOT_ID` 自动穿透、`ChannelGateway`、`RoomModerator` 防回声、5 段 Cron `BotScheduler` 与 `EventTriggerDispatcher`（自动归一化 `zeroflow://` 事件前缀） |
| 飞书动态插件 | `contracts/zeroflow.wit`、`plugins/zf-channel-feishu/` | `zeroflow:channel@1.0.0` 契约、多账号独立 WebSocket 长连接池、纯 Rust Protobuf `pbbp2` 编解码、审批交互卡片双向闭环与真实拉群；通过 `node scripts/build-plugins.mjs --plugins zf-channel-feishu` 打包为动态库 |
| 无头守护进程与控制面 | `crates/zf-workbench/src/{daemon,bot_ops,protocol}.rs` | 单例 `zf daemon`（零端口本地 IPC）、`WorkbenchBackend::start_bot_services` 统一启动逻辑、工作流优化闭环、`bot_get_toml` / `bot_update_toml` RPC 与跨平台开机自启服务模板 |
| CLI 一等公民 | `crates/zf-cli/src/{bot_cli,main}.rs` | `zf daemon` / `zf bot` / `zf channel` / `zf room` / `zf action` / `zf ctl`（自动读取 `ZF_BOT_ID` 过护栏与审计）/ `zf serve --attach` |
| 桌面端工作台 | `apps/desktop/src-tauri/src/{commands,lib}.rs`、`apps/desktop/src/views/AssistantsView.tsx`、`apps/desktop/src/components/config/ChannelSettingsPane.tsx`、`apps/desktop/src/preview/mockBotBackend.ts` | 「助手」一级全贴边工作台（助手/群聊双段列表、自主权矩阵、定时例程、事件触发器、`bot.toml` 编辑弹窗、工作流优化体检、审计日志）与「设置 → IM 通道与配对」；浏览器预览模式完整支持交互演示 |

### 10.2 常用 CLI 速查

```bash
# 守护进程与开机自启
zf daemon start
zf daemon status
zf daemon install-service --dry-run
zf daemon stop

# 自由创建与管理自定义助手（无预定义角色枚举）
zf bot create my-helper --name "项目协调助手" --runtime claude
zf bot list
zf bot mode set my-helper --reactive true --heartbeat-interval 15m --quiet-hours 23:00-08:00
zf bot memory write my-helper SOUL.md --content "简洁直接，先给结论。"
zf bot chat my-helper "帮我查看当前未闭环行动项"

# 多飞书机器人账号与配对审批
zf channel account add feishu-a --kind feishu --name "协调机器人" --app-id cli_xxx --secret-ref env:FEISHU_SECRET_A
zf channel account connect feishu-a
zf channel pairing list --pending-only

# 站内多助手协作群聊与飞书真实拉群
zf room create "发布协同群" --bot my-helper --bot qa-helper --max-bot-hops 3
zf room send <room_id> "@my-helper 同步一下阻塞审批"
zf room delegate <room_id> --from my-helper --to qa-helper --brief "检查近期返工热点"

# 受护栏审计的统一控制面（在 Bot 运行时内自动读取 ZF_BOT_ID）
zf ctl overview
zf ctl --as-bot my-helper optimize-workflow --bot my-helper --workflow demo-workflow
```

### 10.3 桌面端启动与防双开冲突机制

- 桌面端入口位于左侧导航 **「助手」** 与 **「设置 → IM 通道与配对」**。
- 桌面端 Local 模式启动后会自动探测本机 `$ZEROFLOW_HOME/daemon.sock`（Windows 为 Named Pipe）：
  - **未检测到独立 `zf daemon`**：自动调用 `local_backend.start_bot_services(true, shutdown_rx)`，飞书 WS 长连接、审批卡片回调、`BotScheduler` 与 `EventTriggerDispatcher` 开箱即用；
  - **已检测到独立 `zf daemon`**：仅调用 `local_backend.start_bot_services(false, shutdown_rx)`（仅挂本地审批回调），杜绝双开抢占飞书长连接或重复触发例程。
- 远程 SSH 场景可通过 `zf serve --attach` 复用远端常驻 `zf daemon` 的全部 Bot 与 IM 连接。


# ADR-011 能力底座不定义 Bot、无头 Daemon 常驻与多飞书机器人架构

- 状态：已决定
- 日期：2026-12-30
- 决策方式：拍板
- 负责人：ZeroFlow 架构组
- 截止：v8.0

## 背景

ZeroFlow 截至 v7.0 已具备强契约动态工作流引擎、多 Runtime BYOS 插件、宿主真相金库、审批与 Gerrit 评审中心以及无头 `WorkbenchBackend`（[server.rs](../../crates/zf-workbench/src/server.rs)）。随着用户希望将 ZeroFlow 从「桌面端按需打开的单流调度台」升级为「可绑定飞书等通讯软件、在工作流之上统筹任务/行动项/群聊/工作流优化的长期助手平台」，需要明确以下 4 个核心架构决策：

1. ZeroFlow 是否应该预定义固定种类的 Bot（如总助理 / 专员 / 值守员）与固定工作模式？
2. 7×24 在线的 IM 长连接与定时巡检应当寄生在桌面窗口，还是下沉为独立常驻进程？
3. Bot 的推理引擎应当新建独立 LLM HTTP 客户端，还是复用既有 `zeroflow:runtime@2.0.0` 插件？
4. 接入飞书多 Bot 群聊时，采用「单飞书应用多虚拟角色」还是支持「多 Bot 绑定多个独立飞书机器人」？

## 选项

### 问题 1：Bot 定义方式
- **选项 1A**：内置固定角色枚举（如 `ChiefOfStaff` / `Specialist` / `Supervisor`）及绑定行为。
  - *缺点*：限制用户创造力，难以覆盖真实团队千变万化的协作模式，违背 ZeroFlow Core 保持通用平台底座的原则。
- **选项 1B（采纳）**：**ZeroFlow 提供正交能力原语，不定义 Bot**。无写死角色枚举与固定工作模式，用户可通过 UI 或 `zf bot` CLI 自由创建、配置、克隆、删除任意数量的 Bot，自由组合工作模式、工作流绑定、通道绑定与权限矩阵。官方仅在市场提供可选 Starter Blueprint 模板。

### 问题 2：常驻运行形态
- **选项 2A**：仅依赖桌面端最小化到系统托盘常驻。
  - *缺点*：无法在无头 Linux 服务器 / Mac Mini 上 7×24 运行，CLI 与桌面端并发操作时存在 SQLite 与 WS 双进程冲突风险。
- **选项 2B（采纳）**：同步构建单例无头守护进程 **`zf daemon`**，独家持有 `WorkbenchBackend` 与飞书 WS 连接池，仅监听用户级本地 IPC（Unix `0600` Socket / Windows SID DACL Named Pipe，严守零端口面红线），由桌面端、CLI 与远端 SSH `zf serve --attach` 多路并发附着。

### 问题 3：Bot 推理与执行底座
- **选项 3A**：在 `zf-bot` 中自建一套直连 OpenAI/Anthropic/Gemini 的 HTTP API 客户端。
  - *缺点*：造成两套模型配置、两套鉴权、两套会话与工具体系割裂，无法复用用户已登录的 BYOS CLI 订阅。
- **选项 3B（采纳）**：全面复用既有 **`zeroflow:runtime@2.0.0`** 插件体系，并支持在 `bot.toml` 中通过 `[execution.profiles.*]` 按运行场景（`interactive` / `heartbeat` / `group_triage` / `background`）覆写不同 Runtime、模型与推理强度。

### 问题 4：飞书多 Bot 接入形态
- **选项 4A**：只支持 1 个飞书自建应用，用卡片头模拟多个角色。
  - *缺点*：群内缺乏独立机器人头像与原生 `@mention` 交互体验，无法满足真实多 Bot 协同诉求。
- **选项 4B（采纳）**：通过 ZPF 新增 `zeroflow:channel@1.0.0` 契约与 `plugins/zf-channel-feishu` **按账号隔离的多连接池**，支持多个 Bot 分别绑定多个独立飞书 App（各自独立 WS 长连接、独立头像与 `@mention`），拉群时真实拉入多个飞书机器人；同时在 `RoomModerator` 层强制实施 `(channel_kind, external_chat_id, external_message_id)` 全局入站去重与外部回声拦截，自然兼容单应用代理兜底。

## 判定标准

1. 是否坚持「平台提供能力、用户自由定义形态」的通用化原则；
2. 是否维持 ZeroFlow 零开放 TCP/UDP 端口与 Windows 无控制台弹窗的安全红线；
3. 是否最大限度复用既有 `WorkbenchBackend`、`WireMessage`、`zeroflow:runtime@2.0.0` 与 `zf` CLI 优先原则；
4. 是否从机制上杜绝多飞书机器人同群时的重复回复与互相回声死循环。

## 决策

全部采纳选项 **1B + 2B + 3B + 4B**，完整工程规范见 [15-v8-Bot助手底座与全双工IM群聊架构](../design/15-v8-Bot助手底座与全双工IM群聊架构.md)。

## 理由

- 延续 ZeroFlow v7.0 的「Core 100% 领域无关」铁律：不预定义 Bot 与不预定义行业工作流一脉相承；
- 现有 `crates/zf-workbench` 已经完成了无头化与 `WireMessage` 线协议解耦，演进出 `zf daemon` 投入可控且收益极大；
- 复用 `zeroflow:runtime@2.0.0` 与按场景 Profile 覆写兼顾了 BYOS 订阅复用与轻量 Heartbeat 巡检成本控制；
- 多账号连接池 + `RoomModerator` 全局去重一次性解决多飞书机器人进群的原生体验与防回声安全性。

## 影响

- **新增模块**：`crates/zf-bot`、`plugins/zf-channel-feishu`、`contracts/zeroflow.wit`（追加 `zeroflow:channel@1.0.0`）。
- **扩展模块**：`crates/zf-contracts`、`crates/zf-store`（新增 12 张表）、`crates/zf-host`、`crates/zf-workbench`（新增 `daemon` 多路复用服务端与 RPC 路由）、`crates/zf-cli`（新增 `daemon` / `bot` / `channel` / `room` / `action` / `ctl` 命令）、`apps/desktop`（新增「助手」工作台视图与「IM 通道与配对」设置页）。
- **与既有模块边界**：[notifier.rs](../../crates/zf-workbench/src/notifier.rs) 保留用于无 App 凭据的轻量单向 Webhook 告警，与 `zeroflow:channel` 并存不替代。
- **Windows 红线**：桌面端自动拉起 `zf daemon` 必须统一经由 `zf_vault::proc::hidden_command` 或 `configure_isolated_command` 设置 `CREATE_NO_WINDOW`。

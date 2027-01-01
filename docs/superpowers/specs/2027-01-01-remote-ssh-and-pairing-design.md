# ZeroFlow SSH 与远程电脑连接重构设计规范

- **日期**：2027-01-01
- **状态**：待评审
- **关联文档**：[ADR-011 能力底座不定义 Bot、无头 Daemon 常驻与多飞书机器人架构](../../adr/ADR-011-能力底座不定义Bot与无头Daemon常驻架构.md)

---

## 一、背景、目标与范围边界

### 1.1 现状痛点

ZeroFlow 现有远程实现（`apps/desktop/src-tauri/src/remote/` + `AppRouter`）采用类似 VS Code Remote-SSH 的「一主机一独立窗口 + 临时 `zf serve --stdio`」模式，在实际多机协同与长期自主执行场景下存在四类根本局限：

1. **断线即杀任务，未利用常驻守护进程**：尽管 `crates/zf-workbench/src/daemon.rs` 已实现 `zf daemon` 与 `zf serve --attach`，但桌面端仍通过 SSH 启动一次性 `zf serve --stdio`，且断开时主动发送 `shutdown` 并 `kill` 子进程。笔记本合盖、断网或关闭窗口都会中断远端任务与终端。
2. **多窗口割裂，无法统一调度多机**：每连接一台远端主机都必须打开独立桌面窗口，各机器的工作流运行态势、审批、助手、Worktree 与配置彼此隔离，既容易漏掉远端待审批事项，也无法跨机器协同。
3. **连接模式单一，强依赖 SSH 服务**：缺少面向个人电脑（另一台 Mac、Windows 台式机或家用 Linux 盒）的配对直连模式；在未开启 `sshd` 的电脑上无法快速接入 ZeroFlow。
4. **SSH 运维与开发体验不足**：缺少 `ControlMaster` 复用导致探活/上传/启动重复握手；缺少远端监听端口自动发现与一键本地转发；缺少平滑的远端版本升级与失败回滚机制。

### 1.2 借鉴理念（Orca + Kettu）

本设计综合借鉴 **Orca** 与 **Kettu** 的核心模式，并原生贴合 ZeroFlow 的 Rust + Tauri v2 + `WorkbenchBackend` 底座：

- **借鉴 Orca**：远端托管常驻守护进程（断网不断任务、PTY 断线回放）、SSH `ControlMaster` 复用与版本升级/回滚（`update` / `rollback`）、远端端口探测与一键本地转发（Ports）、`serve` 配对码与来源网段白名单（默认拒绝公网）、以及设置的「便携偏好 vs 主机专属」分层与「从本机复制（Copy from this computer）」一键跨机同步。
- **借鉴 Kettu**：单窗口统一多机工作台（侧栏统一主机状态枢纽、`Settings › Hosts`）、跨运行时且跨机器的统一助手体验（联邦助手列表 + `@主机名` 跨机路由）、跨机联邦收件箱（Inbox / Approvals）、主机插件（Host Plugins）边界。

### 1.3 目标（第一期必须落地）

1. **彻底重构为单窗口统一工作台**：移除独立远程窗口机制，在同一主窗口内并存「本机 + 多台远程机器」。
2. **双接入通道**：
   - **SSH / WSL 托管主机**：附着远端常驻 `zf daemon`（`zf serve --attach`），实现 7×24 后台持续执行与断线指数退避自动重连。
   - **局域网 / Tailscale 远程电脑配对直连**：基于标准 **WSS（TLS 1.3 + WebSocket）** + 自签证书 SPKI 公钥指纹 Pinning + 一次性配对码交换持久化设备 Token，无需开启 SSH 即可跨 Win/Mac/Linux 配对互连。
3. **四项核心增强能力**：
   - 远端常驻 Daemon 附着、守护脱离、状态/日志/重启/停止管理与 PTY 断线回放；
   - 远端监听端口跨平台自动探测与双通道（SSH `-L` / WSS 二进制流）一键本地转发；
   - 被控电脑配对中心（桌面端 + CLI 一键开启、生成短时配对码与多地址链接、管理与吊销已配对设备）；
   - SSH `ControlMaster` 连接复用、远端部署流水线优化与原子升级/回滚。
4. **Orca/Kettu 风格的跨机助手、设置分层与联邦视图**：跨机聚合控制塔/决策收件箱/助手、`@主机名` 跨机路由、按语义分层的设置与一键跨机复制配置，以及对齐的 `zf host` / `zf pair` / `zf serve` / `zf ctl --host` CLI。

### 1.4 明确非目标（不纳入本期）

- **不保留「独立远程窗口打开」**：严格收敛为单窗口统一工作台，避免多窗口状态分裂与 WebView2 创建重入复杂度。
- **不自建公网穿透中继服务器（Relay）**：本期覆盖局域网、Tailscale/VPN 与用户自配反向代理（`wss://`）；独立无状态 E2EE Relay 服务留待后续独立子项目。
- **不做 SSH 交互式密码 / Passphrase / MFA 弹窗**：SSH 继续以标准密钥、`ssh-agent`（含 FIDO2 安全密钥代理）与 `~/.ssh/config` 为主。

---

## 二、整体架构与模块边界

### 2.1 系统架构总览

```mermaid
flowchart TB
    subgraph Desktop["ZeroFlow 桌面端（单窗口统一工作台）"]
        UI["React UI：多机项目树 / 联邦态势与收件箱 / 跨机助手 / 分层设置"]
        API["HostStore & api.forHost(hostId) & zeroflow://host-event"]
        HUB["HostHub（apps/desktop/src-tauri）\nlocal: WorkbenchBackend + remote: HostManager"]
        UI --> API --> HUB
    end

    subgraph Shared["共享核心 crates/zf-remote（桌面端与 zf-cli 共用）"]
        MGR["HostManager 连接池 & 状态机 & 退避重连"]
        STORE["HostStore（hosts.json + zf-vault 凭据）"]
        DEPLOY["Deployer（探活 / 缓存上传 / 源码编译 / 升级回滚）"]
        TUNNEL["TunnelManager（SSH -L / WSS 二进制隧道）"]
        SSH["SSH / WSL Transport\nControlMaster + zf serve --attach"]
        WSS["WSS Pair Transport\nTLS 1.3 + SPKI Pinning + WS"]
        MGR --> STORE
        MGR --> DEPLOY
        MGR --> TUNNEL
        MGR --> SSH
        MGR --> WSS
    end

    HUB --> MGR
    CLI["zf-cli（zf host / zf pair / zf ctl --host）"] --> MGR

    subgraph Remote["远端机器 / 被控电脑（Linux / macOS / Windows）"]
        DAEMON["常驻单例 zf daemon / 开启被控模式的桌面后端"]
        IPC["用户级本地 IPC（Unix 0600 Socket / Win Named Pipe）"]
        LISTENER["可选 WSS RemoteListener（默认关闭，TLS 1.3）"]
        WB["WorkbenchBackend（工作区 / 流 / PTY / Bot / 端口探测）"]
        IPC --> WB
        LISTENER --> WB
        DAEMON --- IPC
        DAEMON --- LISTENER
    end

    SSH -->|"stdio attach"| IPC
    WSS -->|"WSS 文本 RPC/Event + 二进制端口隧道"| LISTENER
```

### 2.2 Crate 与模块职责划分

每个模块保持单一职责、接口清晰，可独立编写单元与集成测试：

#### 1. 新增独立共享库 `crates/zf-remote`（零 Tauri 依赖）

同时被 `apps/desktop/src-tauri` 与 `crates/zf-cli` 依赖，确保桌面端与命令行 100% 共享主机配置、传输、部署与端口转发能力：

| 模块 | 职责 | 对外核心抽象 |
|---|---|---|
| `model.rs` | 统一主机模型、连接状态机、端口转发规则、Daemon 运维 DTO | `HostId`, `HostKind` (`Local` / `Ssh` / `Wsl` / `Paired`), `HostRecord`, `HostConnectionPhase`, `HostStatusSnapshot`, `PortForwardRule`, `PairingUri` |
| `store.rs` | `~/.zeroflow/hosts.json` 持久化、`remotes.json` 自动迁移、`zf-vault` 凭据读写 | `HostConfigStore`（`list` / `get` / `upsert` / `delete` / `migrate_legacy`） |
| `discovery.rs` | `~/.ssh/config` 解析（含 `Include` 递归与 first-match 语义）与 Windows WSL 发行版发现 | `discover_ssh_config_hosts()`, `discover_wsl_distros()` |
| `ssh_wsl.rs` | SSH/WSL 命令构建、Unix `ControlMaster` 复用管理、远端环境探活、`zf serve --attach` 流拉起 | `SshWslTransport`, `probe_remote()`, `spawn_attach_stream()` |
| `wss_client.rs` | `zf://pair?...` 解析、SPKI 指纹 Pinning 校验器、配对握手换取设备 Token、多地址竞速回退连接 `/zf/v1/ws` | `WssTransport`, `pair_with_remote()`, `SpkiPinnedVerifier` |
| `deployer.rs` | 预编译缓存查找、下载源模板拉取、无头源码 tar 打包编译、原子升级（`zf.new` → `zf.prev` → `zf`）与一键回滚 | `deploy_or_upgrade_remote()`, `rollback_remote_binary()` |
| `tunnel.rs` | 跨通道本地端口转发生命周期、自动分配空闲端口、断线自动恢复 | `TunnelManager`（统一封装 SSH `-O forward`/`ssh -N -L` 与 WSS 二进制多路复用流） |
| `manager.rs` | 多机连接池：单机独立 Tokio 状态机、心跳保活、指数退避重连、并发 RPC 派发、事件汇聚广播 | `HostManager`, `HostEventEnvelope` |

#### 2. 扩展服务端 `crates/zf-workbench`

| 模块 | 改动说明 |
|---|---|
| `remote_listener.rs`（新增） | 被控端 WSS 监听器：加载/保存 `$ZF_HOME/remote_access.json`、`rcgen` 生成持久化自签证书与 SPKI 指纹、来源网段校验、短时配对码签发与防爆破核销、已配对设备表与即时吊销踢线、WS 文本帧桥接 `serve_io` 与二进制帧回环端口隧道代理。 |
| `ports.rs`（新增） | 跨平台活跃监听端口探测（Linux `/proc/net/tcp*`、macOS `lsof`、Windows `hidden_command`），过滤系统与 ZeroFlow 自身端口并按 `cwd` 自动关联工作区。 |
| `daemon.rs`（扩展） | 完善 `spawn_daemon_background` 跨平台守护脱离（Unix `setsid()` + 重定向日志 fd；Windows `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`）；支持挂接 `RemoteListenerHandle`；补齐 `daemon_restart` / `daemon_stop` / `daemon_logs` 实现。 |
| `terminal.rs`（扩展） | 为每个活跃 PTY 会话增加 64 KiB 环形输出缓冲；`pty_open` 命中已存活 `session_id` 时复用原 PTY 并返回 `replay_buffer` 实现断线无损续接。 |
| `protocol.rs`（扩展） | 新增 RPC 派发：`daemon_logs`、`daemon_restart`、`daemon_stop`、`ports_list`、`remote_access_status`、`remote_access_configure`、`remote_access_create_pairing`、`remote_access_list_devices`、`remote_access_revoke_device`、`remote_access_reset_identity`；扩展 `server_info_json()` 与 `DaemonStatusDto`。 |

#### 3. 瘦身桌面端 `apps/desktop/src-tauri`

- **移除旧多窗口实现**：删除 `apps/desktop/src-tauri/src/remote/` 与 `remote_open_window` / `remote_focus_window` / `remote_open_local_window` 命令，应用严格维持单主窗口运行。
- **用 `HostHub` 取代 `AppRouter`**（`state.rs`）：
  - `local: Arc<WorkbenchBackend>`（对应 `host_id = "local"`，始终就绪）；
  - `remote: Arc<zf_remote::HostManager>`（管理全部远端主机连接池、配置存储与端口转发）。
- **IPC 路由与联邦查询（`commands.rs`）**：
  - 保留既有本地 commands 向后兼容（直接调用 `hub.local`）；
  - 新增统一多机代理入口 **`host_rpc(host_id: String, method: String, params: Value)`**：
    - `host_id == "local"` 时直接调用 `zf_workbench::protocol::dispatch_rpc(&hub.local, &method, params)`；
    - 其他 `host_id` 时交由 `hub.remote.call(&host_id, &method, params)` 转发，**远端不可达或未连接时立即返回错误，严禁回退到 `local`**；
  - 新增主机与端口管理命令：`hosts_list_inventory`、`hosts_save_ssh`、`hosts_pair_add`、`hosts_delete`、`hosts_connect`、`hosts_disconnect`、`hosts_test_connection`、`hosts_upgrade_remote`、`hosts_rollback_remote`、`hosts_daemon_action`、`hosts_list_ports`、`hosts_forward_port`、`hosts_stop_forward`、`hosts_copy_config`（支持从源主机复制 MCP / Skills / Prompts / 非敏感插件配置到目标主机）；
  - 新增跨机联邦聚合命令：`federated_list_workspaces`、`federated_list_flows`、`federated_list_approvals`、`federated_list_assistants`、`federated_list_worktrees`、`federated_watchdog_health`。每条聚合命令在 Rust 侧对 `local` 与所有在线远端并发执行（单机设置 4 秒超时降级），返回 `{ items, host_errors }`，保证任意一台慢机或离线机绝不阻塞主界面。
- **统一事件信封**：
  - 本地 `WorkbenchBackend` 事件与 `HostManager` 收到的所有远端事件，统一包装为 `HostEventEnvelope { host_id, event, payload }` 并通过 `zeroflow://host-event` 推送到主窗口（同时为向后兼容旧监听保留本机 `local` 原始事件名，直至前端调用点全部迁移到 `host-event`）。

### 2.3 工程与安全红线

1. **严禁跨机静默回退**：任何指定远端 `host_id` 的 RPC 或写入操作在目标机离线时必须显式报错，绝不落到本地 `WorkbenchBackend`。
2. **默认零端口暴露**：被控端 WSS 监听器默认关闭（`enabled = false`），延续 `ADR-011` 本地零端口面红线；仅在用户显式启用远程被控或显式传入 `--listen` 时才绑定 TCP 端口。
3. **零明文凭据落盘**：主控端设备 Token 统一存入 `zf-vault` 加密保险箱；被控端仅保存 Token 的 SHA-256 哈希；跨机配置复制功能严格剥离密钥并提示目标主机补录。
4. **Windows 无黑框红线**：`zf-remote` 与 `zf-workbench::ports` / `daemon` 中所有同步与异步子进程拉起（`ssh`、`wsl.exe`、`netstat`、`zf daemon`）均统一经 `zf_vault::proc::hidden_command` 或 `zf_runtime_kit::proc::configure_isolated_command` 设置 `CREATE_NO_WINDOW`。

---

## 三、远端常驻 Daemon 附着、SSH/WSL 传输与版本生命周期

### 3.1 从临时 stdio 到常驻 `zf daemon` + `zf serve --attach`

#### 守护进程脱离（Daemonize Detach）

在 `crates/zf-workbench/src/daemon.rs` 的 `spawn_daemon_background` 中确保由 `zf serve --attach` 首次拉起的 `zf daemon` 完全脱离父 SSH 会话生命周期：

- **Unix（Linux / macOS）**：
  - 提前将 `stdin` 设为 `Stdio::null()`，`stdout` / `stderr` 重定向到 `$ZF_HOME/logs/daemon.log`（绝不继承 SSH 通道管道 fd，防止 SSH 退出挂起）；
  - 在 `unsafe { cmd.pre_exec(...) }` 中调用 `libc::setsid()` 创建新会话并脱离控制终端，免疫父 SSH 退出发送的 `SIGHUP`。
- **Windows**：
  - 通过封装辅助函数设置 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS`（`0x0800_0000 | 0x0000_0200 | 0x0000_0008`），确保子进程既无黑框弹窗又不随父会话退出。

#### 断开语义与生命周期分离

- **客户端断开（Disconnect / 关闭桌面端 / 网络中断）**：仅关闭本地 SSH/WSS 连接，**绝不发送 `shutdown` RPC**。远端 `zf daemon` 及内部所有活跃工作流、Agent 会话、PTY 终端与 Bot 调度继续 7×24 运行。
- **显式停止远端服务**：仅当用户在界面点击「停止远端服务」或执行 `zf host stop <id>` 时，才调用 `daemon_stop` RPC 触发优雅停机。

#### PTY 断线回放（Scrollback Intact）

在 `crates/zf-workbench/src/terminal.rs` 中：
- 每个 `PtySession` 维护一个 64 KiB 的环形字节缓冲区 `replay_ring: VecDeque<u8>`（UTF-8 安全边界截断），持续记录近期终端输出。
- 当客户端重连后调用 `pty_open(session_id, cwd, cols, rows)` 时：
  - 若 `session_id` 已存在且子进程仍存活，直接调整窗口尺寸（`resize`）、不重新创建 Shell，并在 `PtyOpenResultDto` 中返回 `reattached: true` 与 `replay_data: Option<String>`；
  - 若客户端调用 `pty_list`（新增轻量 RPC），可查询远端当前全部存活 PTY 会话 ID 与工作目录，用于重连后自动恢复终端标签页。

### 3.2 SSH `ControlMaster` 复用与连接状态机

#### SSH 复用策略

- **macOS / Linux 客户端**：
  - 为每台 SSH 主机按 `host_id` 计算稳定短哈希，在 `~/.zeroflow/ssh-ctl/<hash>.sock`（目录权限 `0700`）配置：
    `-o ControlMaster=auto -o ControlPath=<sock> -o ControlPersist=600`；
  - 探活、二进制部署、拉取日志、`-O forward` 端口转发与 `zf serve --attach` 全部复用同一认证连接，将二次操作耗时从数百毫秒降至毫秒级；
  - 删除主机或用户点击「重置连接」时执行 `ssh -O exit` 清理控制 socket。
- **Windows 客户端**：
  - 自动跳过 `ControlMaster` 参数（规避 OpenSSH for Windows 兼容性问题），统一使用 `ServerAliveInterval=15`、`ServerAliveCountMax=3`、`ConnectTimeout=15`，所有拉起强制 `CREATE_NO_WINDOW`。

#### 连接与指数退避重连状态机

每台远端主机在 `HostManager` 内运行独立异步状态机：

```text
Disconnected ──(connect)──► Connecting ──► Probing ──(需部署)──► Deploying ──┐
     ▲                                        │                               │
     │                                   (已有兼容 zf)                        ▼
 (disconnect)                                 └──────────────────────────► Attaching
     │                                                                        │
     │       ┌──(手动立即重连 / 退避计时到期)──────────────────────────────────┘
     │       │                                                                ▼
     ├──── Reconnecting { attempt, next_retry_ms } ◄──(EOF / 心跳超时)─── Connected
     │
     └──── Error { code, message, recoverable } ◄──(认证失败 / 协议不兼容 / 部署失败)
```

- **自动重连策略**：
  - 仅从 `Connected` 或可恢复网络中断转入 `Reconnecting`；若是明确的认证失败（`AUTH_FAILED` / `TOKEN_REVOKED`）或协议主版本不兼容（`PROTOCOL_MISMATCH`），则停在 `Error` 避免无意义循环。
  - 退避间隔：`1s → 2s → 4s → 8s → 15s → 30s`（上限 30s，叠加 ±20% 随机抖动），持续后台探测直至恢复或用户手动点击「断开 / 停止重试」。
  - 心跳：每 15 秒发送 `WireMessage::Ping`，连续 2 次超时（每次 10 秒）判定链路失效并触发重连。
- **重连后现场恢复**：收到新连接 `Ready` 帧后，自动触发：① 刷新 `HostInfoDto` 与 `DaemonStatusDto`；② 自动恢复 `TunnelManager` 中标记 `auto_restore = true` 的端口转发规则；③ 推送 `zeroflow://host-status` 通知前端刷新该主机工作区、活跃流与重新附着已打开的 PTY 终端。

### 3.3 远端探活、部署流水线与原子升级 / 回滚

#### 探活契约升级（`zf serve --info`）

扩展返回 JSON 结构：
```json
{
  "protocol": 2,
  "version": "0.1.0",
  "build_id": "20270101-ca0568c",
  "os": "linux",
  "arch": "x86_64",
  "supports_attach": true,
  "daemon_running": true,
  "daemon_pid": 48120,
  "binary_path": "/home/nick/.zeroflow-server/bin/zf",
  "has_prev_backup": true
}
```
注：协议版本号升级至 `PROTOCOL_VERSION = 2`（向下兼容 v1 仅当探活检测无 `supports_attach` 时给出升级提示，不静默退化回断线即杀模式）。

#### 四级部署优先级

当远端未安装兼容 `zf` 时，按优先级依次执行：
1. **本机预编译缓存上传**：`~/.zeroflow/remote-bins/zf-<os>-<arch>`、安装包同级 `remote-bins/`、或用户显式指定的本地二进制；
2. **远程下载地址拉取**：配置的下载 URL 模板（支持 `{version}` / `{os}` / `{arch}`，可由配置或 `ZEROFLOW_REMOTE_DOWNLOAD_URL` 指定），安装后自动回传缓存到本机；
3. **用户自定义初始化命令**（`bootstrap_command`）；
4. **开发态轻量源码同步编译**：剔除 Tauri GUI 的无头 tar 包流式同步至 `~/.zeroflow-server/src/` 直播编译（Windows 连无 cargo Linux 机时自动尝试借用本机 WSL 编译），成功后回传缓存供同架构主机免编译秒装。

#### 原子升级与一键回滚

- **版本差异非阻塞提示**：当远端 `protocol` 兼容但 `version` / `build_id` 落后于本机时，先正常建立连接，并在主机条目与状态栏展示柔和的「可升级」提示。
- **原子升级流程（`hosts_upgrade_remote` / `zf host update <id>`）**：
  1. 查询远端 `daemon_status`，若 `active_flows > 0` 且未传 `force: true`，返回 `CONFIRM_ACTIVE_FLOWS { active_flows }` 由前端弹窗二次确认；
  2. 将新版二进制写入 `~/.zeroflow-server/bin/zf.new` 并设置权限 `0700`；
  3. 执行 `zf.new serve --info` 校验平台架构与协议版本合法；
  4. 原子备份当前二进制 `cp -f zf zf.prev`，再原子替换 `mv -f zf.new zf`；
  5. 调用 `daemon_restart` 触发远端平滑重启并重连校验（15 秒内完成 `Ready` 握手）；
  6. **失败自动回滚**：若新版本在 15 秒健康探活窗口内启动失败或无法握手，自动将 `zf.prev` 原子恢复为 `zf` 并重新拉起旧版 `zf daemon`，同时向前端回报完整诊断日志。
- **手动一键回滚（`hosts_rollback_remote` / `zf host rollback <id>`）**：当 `has_prev_backup == true` 时随时可回退至 `zf.prev` 并重启。

### 3.4 远端 Daemon 运维 RPC 清单

| RPC 方法 | 参数 | 返回值 | 说明 |
|---|---|---|---|
| `daemon_status` | `{}` | `DaemonStatusDto`（新增 `uptime_secs`, `active_flows`, `active_ptys`, `binary_path`, `has_prev_backup`, `remote_listener`） | 查询远端守护运行态与负载 |
| `daemon_logs` | `{ tail_lines?: number }`（默认 200，上限 2000） | `{ log_path, lines: Vec<String>, truncated: bool }` | 查看远端 `$ZF_HOME/logs/daemon.log` 尾部日志 |
| `daemon_restart` | `{ binary_path?: string }` | `{ restarting: true, pid }` | 先写重启意图并拉起独立会话新进程等待旧锁释放，当前进程优雅关停 |
| `daemon_stop` | `{}` | `{ stopping: true }` | 触发 `shutdown_tx` 优雅停止远端 `zf daemon` |

---

## 四、WSS 远程电脑配对协议与双通道端口转发引擎

### 4.1 被控端 WSS 监听器与 TLS 身份（`zf-workbench::remote_listener`）

#### 配置文件（`$ZF_HOME/remote_access.json`）

```json
{
  "enabled": false,
  "bind_addr": "0.0.0.0",
  "port": 17860,
  "access_scope": "private_and_tailscale",
  "advertised_url": null,
  "host_name": "Nick-MacMini",
  "instance_id": "0194b8c2-..."
}
```

- **热启停**：`WorkbenchBackend` 内持有一个 `RemoteListenerController`，无论是在桌面端「设置 → 远程与主机」拨动开关，还是通过 `zf daemon` / `zf serve --listen` 启动，均实时绑定/释放 TCP 监听，无需重启整个进程。
- **自签 TLS 1.3 与 SPKI 指纹 Pinning**：
  - 首次开启时使用 `rcgen` 生成 ECDSA P-256 自签证书（SAN 包含 `localhost`、`127.0.0.1`、本机主机名与探测到的 LAN/Tailscale IP，有效期 10 年），持久化至 `$ZF_HOME/tls/server.crt` 与 `$ZF_HOME/tls/server.key`（Unix 强制 `0600`）；
  - 提取证书 SubjectPublicKeyInfo（SPKI）DER 字节计算 `fp = hex(sha256(spki_der))`，作为客户端建立 TLS 握手时的强身份指纹；
  - 提供 `remote_access_reset_identity`（重新生成 `instance_id` + TLS 证书并清空旧设备表），防止克隆虚拟机/系统镜像造成身份冲突。

#### 来源网段访问守卫

TCP `accept` 后、TLS 握手前立即校验对端 IP（若配置了反代且来自本机 `127.0.0.1` / `::1` 则按策略核验）：

| `access_scope` | 允许来源 |
|---|---|
| `loopback_only` | 仅 `127.0.0.0/8`、`::1`（供本地反向代理如 Caddy / Nginx / Tailscale Serve 转发） |
| `private_and_tailscale`（默认） | Loopback + RFC1918 私网（`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`）+ IPv6 Link-Local/ULA（`fe80::/10`, `fc00::/7`）+ Tailscale（`100.64.0.0/10`, `fd7a:115c:a1e0::/48`） |
| `allow_public` | 允许任意 IP（开启时 UI 显式提示安全注意，仍强制 TLS 1.3 + 配对码/设备 Token 认证） |

### 4.2 短时配对码与设备令牌认证

#### 配对 URI 规范

```text
zf://pair?v=1&id=<instance_id>&name=<url_encoded_name>&fp=<spki_sha256_hex>&code=<secret>&addrs=<addr1,addr2>[&url=<wss_url>]
```

- 自动枚举本机活动非环回 IPv4/IPv6 地址，按优先级排序填入 `addrs`：**Tailscale IP（`100.64/10`）置顶 → 局域网 IPv4 → IPv6 ULA**；若配置了 `advertised_url`（如 `wss://dev.example.com`），写入 `url` 字段并置为最高优先候选地址。
- `code` 为 256-bit 随机高熵密钥（Base64URL 无填充）；同时在界面派生展示前 8 位大写分组短码供人类肉眼核对确认。
- 默认 TTL 10 分钟（可配 60–3600 秒）；全局最多存在 1 个未使用的有效配对码，重新生成自动作废旧码；单次配对成功即刻核销。
- **防爆破保护**：使用 `ring::constant_time::verify_slices_are_equal` 恒定时间比对；任意连续 5 次配对码错误后，当前配对码立即作废并触发 30 秒冷却期。

#### 配对与重连握手流程

```mermaid
sequenceDiagram
    participant C as 主控端 (zf-remote)
    participant S as 被控端 (RemoteListener)

    Note over C: 解析 zf://pair?...，按 url -> Tailscale -> LAN 依次尝试
    C->>S: TLS 1.3 握手（自定义校验 ServerCert SPKI == fp）
    C->>S: WS Upgrade GET /zf/v1/pair
    C->>S: JSON { code, client_name, client_os, client_arch }
    S->>S: 恒定时间校验 code + 核销一次性配对码
    S->>S: 生成 device_id + 256-bit device_token，仅持久化 sha256(token)
    S-->>C: JSON { ok: true, device_id, device_token, host_info }
    Note over C: device_token 写入 zf-vault；主机元数据写入 hosts.json

    Note over C,S: 后续常规业务连接与断线重连
    C->>S: TLS 1.3 握手（SPKI == fp）
    C->>S: WS Upgrade GET /zf/v1/ws (Authorization: Bearer <token>, X-ZF-Device-Id)
    S->>S: 校验 device_id 存在且未被吊销 & sha256(token) 匹配
    S-->>C: WS Text Frame: WireMessage::Ready
    C<<->>S: WS Text Frame: WireMessage (RPC / Event / Ping / Pong)
    C<<->>S: WS Binary Frame: 端口转发多路复用流
```

- **TLS 校验分支（消除直连与反代歧义）**：
  - 当客户端连接 `addrs` 中的直连 IP/端口时，强制使用自定义 `ServerCertVerifier` 校验服务端证书 `SPKI SHA-256 == fp`（严格防中间人）；
  - 当客户端连接配对链接中显式指定的反代 `url=wss://<domain>` 时，采用标准 WebPKI/系统信任根校验证书与主机名，并在配对与常规握手响应中强校验服务端 `host_info.instance_id == id`。
- **已配对设备管理（`$ZF_HOME/paired_devices.json`）**：记录 `device_id`、`device_name`、`client_os`、`client_arch`、`token_sha256`、`paired_at`、`last_seen_at`、`revoked_at`。
- **即时吊销踢线**：调用 `remote_access_revoke_device(device_id)` 后，服务端将设备标记为吊销并立即通过 `watch`/`CancellationToken` 切断该 `device_id` 下全部活跃 WSS 连接与端口转发流；客户端收到关闭码 `4401 (TOKEN_REVOKED)` 后停止自动重连，在界面明确提示「已被远端主机撤销访问权限，请重新配对」。

### 4.3 远端端口探测与双通道一键转发引擎

#### 跨平台活跃监听端口探测（`zf-workbench::ports`）

RPC `ports_list` 返回 `Vec<ListeningPortDto>`：
```json
{
  "port": 5173,
  "bind_addr": "127.0.0.1",
  "pid": 12456,
  "process_name": "node",
  "command_preview": "vite --port 5173",
  "cwd": "/home/nick/projects/app",
  "workspace_id": "ws-01",
  "protocol_hint": "http"
}
```

- **Linux**：直接解析 `/proc/net/tcp`、`/proc/net/tcp6` 中状态为 `0A`（`TCP_LISTEN`）的 inode，反查 `/proc/<pid>/fd/*` 映射 PID、`/proc/<pid>/cmdline` 与 `/proc/<pid>/cwd`（纯文件系统读取，零外部命令依赖）。
- **macOS**：调用 `lsof -nP -iTCP -sTCP:LISTEN -F pcPn` 解析结构化字段，并结合 `lsof -a -p <pid> -d cwd -Fn` 解析进程工作目录。
- **Windows**：通过 `zf_vault::proc::hidden_command` 执行 `netstat -ano -p TCP`（解析 `LISTENING` 行）+ 轻量进程名查询，零黑框弹窗。
- **过滤规则**：自动剔除 ZeroFlow 自身 WSS 监听端口、系统保留端口（如 `< 1024` 且非当前用户进程，或 mDNS/AirPlay/System 进程），并按 `cwd` 前缀自动匹配已注册的 `workspace_id`。

#### 双通道统一端口转发（`zf-remote::tunnel`）

转发规则持久化在主机的 `port_forwards` 列表中（支持 `auto_restore: bool`），本地端口若传 `0` 或被占用则自动顺延分配空闲端口并回显实际本地地址 `http://127.0.0.1:<local_port>`。

1. **SSH 主机转发**：
   - **Unix（启用 ControlMaster）**：通过 `ssh -S <ctl_sock> -O forward -L 127.0.0.1:<local>:127.0.0.1:<remote> <dest>` 毫秒级开启转发，停止时执行 `-O cancel`；
   - **Windows / 非复用模式**：拉起独立受控子进程 `ssh -N -T -o ExitOnForwardFailure=yes -L 127.0.0.1:<local>:127.0.0.1:<remote> <dest>`（`CREATE_NO_WINDOW` + `kill_on_drop(true)`）。
2. **WSS 配对主机转发（二进制多路复用隧道）**：
   - 本地 `TunnelManager` 监听 `127.0.0.1:<local_port>`，每接受一个本地 TCP 连接即分配单调递增 `stream_id: u32`，在同一条已认证 WSS 连接上收发二进制帧：
     - 帧格式：`[op: u8][stream_id: u32 big-endian][payload: bytes]`
     - `0x01 OPEN`：载荷为 UTF-8 JSON `{"host":"127.0.0.1","port":5173}`
     - `0x02 OPEN_OK`：远端连接目标成功
     - `0x03 OPEN_ERR`：载荷为 UTF-8 错误信息
     - `0x04 DATA`：单帧最大 32 KiB 原始 TCP 载荷
     - `0x05 CLOSE`：半关闭/关闭流
   - **流量隔离与背压**：WSS 发送端将文本帧（RPC/心跳/事件）置于高优先级队列，二进制隧道帧置于受限缓冲队列（每流上限 256 KiB），确保大文件下载或 HMR 流量绝不会饿死 RPC 与心跳。
   - **安全围栏**：被控端收到 `OPEN` 帧时，默认**仅允许连接 `127.0.0.1` 或 `::1`**，拒绝指向外部/局域网其他 IP 的目标地址，杜绝被控电脑被滥用为内网跳板。

---

## 五、单窗口多机前端架构、跨机助手与设置分层（借鉴 Orca & Kettu）

### 5.1 前端路由底座改造

1. **`HostStore`（`apps/desktop/src/stores/hostStore.ts`）**：
   - 集中维护 `hosts: HostSummary[]`（`local` 永远置顶）、连接状态、版本升级提示、活跃端口与转发规则列表、主机级运行健康；
   - 统一监听 `zeroflow://host-event` 与 `zeroflow://host-status`；
   - 将流会话实时缓存（`flowSessionStore`）的索引键升级为复合键 **`${hostId}::${flowId}`**，所有工作区选择态升级为 `{ hostId, workspaceId }`，彻底消除跨机 ID 碰撞或流式文本串台。
2. **`api.forHost(hostId)`（`apps/desktop/src/api.ts`）**：
   - 提供轻量主机代理工厂：当 `hostId === "local"` 或任意远端 ID 时，业务调用统一走 `invoke("host_rpc", { hostId, method, params })`；
   - 原有组件（`FlowDetailView`、`PlainChatView`、`ContentBrowserPane`、`WorkspaceFileTreePane`、`WorkspaceTerminalPane`、`RuntimesView`、`PluginsView` 等）仅需接收 `hostId` 即可透明复用，零代码复制。
3. **移除全屏阻塞遮罩与多窗口逻辑**：
   - 删除 `RemoteConnectionOverlay` 全屏遮罩、`RemoteConnectModal` 中「新窗口打开 / 打开本地窗口 / 已打开的远端窗口」逻辑；
   - 若某台远端机器断开或重连中，仅在当前选中的该远端会话顶部展示克制的非阻塞状态横幅（含重连进度、查看日志抽屉与一键立即重连按钮），用户可随时点击侧栏切换到本机或其他在线主机继续工作。

### 5.2 跨运行时 + 跨机器助手（Assistants）

严格对标 **Kettu**（`@computer` 跨机助手）与 **Orca**（跨机 Bot 触达）：

- **联邦聚合会话列表**：
  - 助手左栏统一展示「本机 + 所有已连接远端主机」的 Bot 与协作群聊（例如常驻在 7×24 Linux 服务器/Mac mini 上绑定飞书的远端 Bot 会直接出现在列表中）；
  - 仅在非本机 Bot 上展示简洁主机标签（如 `mac-mini`），所有 Bot 全在本机时不显示额外噪音；未读计数与 `@我` 提醒全机汇总至侧栏「助手」角标。
- **1v1 跨机执行与 `@主机名` 路由**：
  - 延续现有跨运行时体验（随时在对话输入框切换 Runtime、模型与推理强度）；
  - 当存在在线远端主机时，1v1 助手输入框支持 **`@主机名` 自动补全**（或底部紧凑的「执行主机」选择器），将本轮指令、工作流派发或命令执行定向路由至目标机器；
  - `BotConfig`（`crates/zf-contracts/src/bot.rs`）新增向后兼容的可选配置节：
    ```toml
    [remote]
    default_target_host = "local"   # 默认执行主机，可设为具体 host_id
    allowed_hosts = ["local"]       # 允许该助手调度的主机白名单，支持 ["*"]
    ```
    本机助手在执行 `zf ctl` / `zf host` 命令时受 `allowed_hosts` 策略校验，可安全跨机查询状态、启动远端工作流与汇总结论。
- **跨机协作群聊（Room）**：
  - 创建/编辑协作群聊时，成员选择器按主机列出所有在线 Bot，允许把分布在不同机器上的 Bot（如本机架构评审 Bot + 远端 GPU 机编译测试 Bot）拉入同一个协作群；
  - 群聊仍由主控端 `RoomModerator` 统一维护黑板、轮次接力（`max_hops`）、全局去重与防回声，调用远端成员 Bot 时透明经由 `HostManager` 下发。

### 5.3 设置分层架构与「从本机复制」（借鉴 Orca & Kettu）

遵循 Orca「Portable 偏好 vs Machine-Specific 环境」分层原则，将现有 `SettingsView` 的 5 个 Tab 扩展为 6 个语义清晰的分区，**不设置易误操作的全局整页切机下拉框**：

| 设置 Tab | 作用域 | 页面内交互与同步机制 |
|---|---|---|
| **外观** | 客户端本机全局 | 主题、亮暗模式、紧凑密度、语言、快捷键；永远只作用于当前桌面端。 |
| **远程与主机** *(新增)* | 多机网络中心 | **卡片 1「远程主机」**：已保存 SSH / WSL / 配对电脑列表（连接/断开、状态点、版本升级提示、展开 Daemon 状态与日志抽屉、重启/停止、升级/回滚、端口转发概览）；`~/.ssh/config` 与 WSL 自动发现一键导入；顶部「添加 SSH 主机」「粘贴配对码连接电脑」按钮。<br/>**卡片 2「本机远程被控与配对」**：默认关闭的 WSS 被控开关、监听端口与网段白名单（仅本机反代 / 私网与 Tailscale / 允许公网）、自定义反代 `wss://` 地址、一键生成 10 分钟配对码与链接（复制 + 倒计时）、已配对设备清单与一键吊销。 |
| **运行时** | 按主机隔离 | 页内顶部提供紧凑的 **Host 选择胶囊**（仅在存在已添加远端时出现）；切到某台远端主机即扫描、启停和配置该机器的 BYOS CLI、登录态与模型列表。 |
| **提示词** | 按主机 + 一键复制 | 页内 Host 选择胶囊；查看远端主机时提供 **「从本机复制到此主机」** 按钮，将本机提示词覆写一键同步到目标主机。 |
| **IM 通道与配对** | 按主机隔离 + 冲突警告 | 页内 Host 选择胶囊，清晰查看哪台主机托管飞书等 IM 长连接；若同一 `app_id` 在多台在线主机同时启用，展示醒目 `NoticeBanner` 提示避免抢占连接。 |
| **扩展（Plugins）** | 主机插件 + 配置同步 | 借鉴 Kettu Host Plugins，按 Host 管理已安装插件与启用态；提供 **「将非敏感配置/Bundle 同步到目标主机」**，严格遵守零密钥落盘红线并提示在目标机补录密钥。 |

### 5.4 其余核心视图的多机定位

1. **左侧边栏（多机项目树 + 统一主机状态枢纽）**：
   - 未添加任何远端机器时，项目区保持现有简洁平铺样式；
   - 添加远端机器后，项目区按主机分块可折叠展示（图标区分 `Laptop` 本机 / `Server` SSH / `Terminal` WSL / `Monitor` 配对电脑 + 语义状态点 + 快捷操作：添加项目 / 连接或重连 / 主机运维菜单）；
   - 点击「添加项目」时，若为主机分组下直接点击则自动锁定该主机，全局点击则在弹窗内可选目标主机（选本机唤起系统目录 dialog，选远端唤起 `RemotePathPickerModal`）；
   - 侧栏底部合并为**单一紧凑的「主机与远程」状态入口**（借鉴 Kettu 合并后的单入口，显示在线远端数量 `.zf-tabular` 徽标），点击展开 `<Popover>` 一览各主机连通状态、一键连接/重连、快捷端口转发与跳转「设置 → 远程与主机」。
2. **运行态势（Control Tower）与决策收件箱（Approvals）**：
   - 默认跨机联邦聚合全部在线主机的运行中工作流、统计指标与待审批/Agent 提问；
   - 顶栏提供 `<Select>` 主机筛选器（`全部主机` / `本机` / 单台远端主机）；每条记录附带归属主机徽标，审批裁决与跳转会话精确作用于对应 `hostId`；单机离线时顶部柔和提示，不影响其余主机交互。
3. **资产集市（Market：工作流 / 智能体 / Skills / MCP）**：
   - **工作流与智能体**：声明式模板支持一键「推送/安装到主机（支持多选本机与在线远端）」；
   - **Skills 与 MCP**：页内提供 Host 选择胶囊查看各主机已装列表，并支持 **「从本机复制到此主机」**（借鉴 Orca MCP 跨机复制），显著降低多机环境配置成本。
4. **编排工坊（Studio）**：
   - 画布编辑保持声明式无关主机；保存发布与试运行时允许选择目标主机（默认本机，也可直接发布并部署到任意在线远端）。
5. **运维监控（Ops）**：
   - **运行健康（Watchdog）与 Worktree**：默认跨机聚合，顶栏支持主机筛选器，可直接对远端 Worktree 执行合并、清理与状态刷新；
   - **工程度量与告警通道**：按顶栏主机筛选器切换单机或聚合查看。
6. **会话页端口转发（借鉴 Orca Ports）**：
   - 远端项目会话顶栏/内容浏览器栏提供紧凑的「端口」按钮（显示已探测/已转发数 `.zf-tabular`），点击展开 `<Popover>`：展示远端自动发现的监听端口（进程名、端口号、所属工作区）及活跃转发规则，支持一键「转发到本地」「浏览器打开」「停止转发」与手动新增端口映射。

### 5.5 Modern UI 规范约束检查

- 严格遵守 `AGENTS.md` 三层 Design Tokens，零硬编码色值、零渐变发光、零装饰 Emoji，统一使用 `lucide-react` 图标（13–16px，`strokeWidth={1.5}`）；
- 所有字号 ≥ `11px`，端口、延迟、在线主机计数、倒计时均使用 `.zf-tabular` + `--zf-font-mono`；
- 「设置 → 远程与主机」遵循独立圆角卡片页（`8px` 外留白与 `8px` 间距、`<Panel>`、`<ListItem bordered>`）；会话页保持全贴边无缝工作台与 `0px` 顶栏分割线对齐；所有顶栏空白区域标注 `data-tauri-drag-region`；
- 运行时与模型名称在所有跨机视图中均经 `resolveRuntimeDisplayName` / `resolveModelDisplayInfo` 映射友好名称（按目标主机 `hostId` 对应的 `runtimeConfigs` 反查，不混用本机扫描缓存）。

---

## 六、CLI 命令体系对齐

`crates/zf-cli` 直接复用 `crates/zf-remote`，让终端用户、脚本与跨机助手拥有与桌面端一致的控制能力：

### 6.1 主机与远端运维（`zf host`）

| 命令 | 说明 |
|---|---|
| `zf host list` | 列出 `local`、已保存主机、自动发现的 SSH/WSL 主机及实时连通状态 |
| `zf host add-ssh <name> --host <h> [--user u] [--port p] [--identity f] [--jump j]` | 保存 SSH 远端主机配置 |
| `zf host add-pair <zf://pair?...> [--name <alias>]` | 通过配对链接完成 TLS SPKI 校验与配对并持久化凭据 |
| `zf host rm <host_id>` | 删除已保存主机配置并清理保险箱凭据与 SSH ControlMaster socket |
| `zf host status <host_id>` | 探活并打印远端 OS/Arch、`zf` 版本、Daemon 运行态与活跃流数量 |
| `zf host logs <host_id> [--tail 200]` | 查看远端 `daemon.log` 日志 |
| `zf host restart <host_id> [--force]` | 重启远端常驻 `zf daemon`（存在活跃流时需 `--force` 或确认） |
| `zf host stop <host_id> [--force]` | 优雅停止远端 `zf daemon` |
| `zf host update <host_id> [--local-bin <path>] [--force]` | 原子升级远端 `zf`（自动保留 `zf.prev`，失败自动回滚） |
| `zf host rollback <host_id>` | 一键回滚远端 `zf` 至 `zf.prev` 并重启 |
| `zf host ports <host_id>` | 列出远端自动发现的活跃监听端口 |
| `zf host forward <host_id> <remote_port> [--local-port <p>]` | 在前台建立 SSH 或 WSS 端口转发隧道（Ctrl+C 退出清理） |

### 6.2 被控端配对与无头服务（`zf pair` / `zf serve`）

| 命令 | 说明 |
|---|---|
| `zf pair [--ttl 600] [--allow-public] [--url wss://...]` | 若被控监听未启用则提示或按 `--enable` 开启，生成短时配对短码、多地址 `zf://pair?...` 链接与 TTL 信息（支持 `--json` 输出） |
| `zf pair list` | 列出本机所有已配对设备（名称、系统、最后活跃、状态） |
| `zf pair revoke <device_id>` | 吊销指定设备并立即踢断其活跃会话 |
| `zf pair reset-identity` | 重置本机 `instance_id` 与 TLS 证书并清空旧设备授权 |
| `zf serve --attach [--data-dir <dir>]` | 自动拉起（带跨平台守护脱离）或附着到本机常驻 `zf daemon` |
| `zf serve --listen <addr:port> [--allow-public \| --refuse-public] [--pairing-address <wss://...>]` | 显式开启无头常驻 WSS 远程被控服务并打印配对链接 |

### 6.3 跨机控制参数（`zf ctl --host`）

为 `zf ctl` 下所有工作台查询与调度子命令追加全局可选参数 `--host <host_id>`（缺省 `"local"`），使跨机助手（在 `allowed_hosts` 策略校验通过的前提下）及自动化脚本可无缝对任意远端机器执行工作区查询、工作流启动、审批查看与状态汇总。

---

## 七、数据迁移、错误处理、范围分解与验收矩阵

### 7.1 平滑数据迁移（`remotes.json` → `hosts.json`）

- 首次加载 `HostConfigStore` 时，若 `~/.zeroflow/hosts.json` 不存在且旧 `~/.zeroflow/remotes.json` 存在：
  - 自动幂等读取全部旧 `RemoteProfile` 转换为 `HostRecord`（`schema: 2`）写入 `hosts.json`；
  - 保留原 `remotes.json` 为只读备份（不删除），确保用户降级旧版桌面端时配置不丢失。

### 7.2 结构化错误码与恢复引导

| 错误码 | 触发场景 | 客户端行为与用户引导 |
|---|---|---|
| `HOST_OFFLINE` | 目标主机未连接时发起 `host_rpc` | 立即报错不回退 `local`，提供「立即连接」按钮 |
| `AUTH_FAILED` | SSH 密钥/权限被拒 | 停在 `Error`（不循环重试），提示检查 `~/.ssh/config` 与 `ssh-agent` |
| `TOKEN_REVOKED` | 被控端吊销该设备（WS `4401`） | 停止自动重连，提示「授权已撤销，请重新配对」 |
| `SPKI_MISMATCH` | TLS 服务端证书指纹与保存的 `fp` 不符 | 立即阻断连接并强告警（可能存在中间人或远端重置了身份），需用户显式重新配对 |
| `PAIRING_EXPIRED` / `PAIRING_LOCKED` | 配对码过期或连续失败 5 次锁定 | 提示在被控端重新生成配对码 |
| `PROTOCOL_MISMATCH` | 远端 `zf` 协议主版本不兼容 | 停在 `Error`，展示「一键升级远端 zf」操作卡片 |
| `SERVER_BINARY_MISSING` | 远端无 `zf` 且自动部署未命中 | 展示部署修复面板（选择本地二进制 / 自定义命令 / 自动源码编译） |
| `PORT_FORWARD_DENIED` | WSS 隧道请求了非 loopback 地址 | 服务端直接返回 `OPEN_ERR`，客户端记录告警 |

### 7.3 实施里程碑划分（面向下一步 `writing-plans`）

整体工程按纵向可独立验证的 5 个阶段推进，每个阶段结束均保持全仓库可编译、测试通过：

1. **阶段 M1（服务端底座）**：`zf-workbench` 实现 `daemon` 守护脱离、PTY 环形回放、运维 RPC（`logs`/`restart`/`stop`）、跨平台 `ports` 探测与 `remote_listener`（TLS 1.3 + SPKI + 配对码 + 设备吊销 + WSS 二进制隧道）。
2. **阶段 M2（共享远程核心 `crates/zf-remote`）**：建设 `model` / `store`（含迁移）/ `discovery` / `ssh_wsl`（含 `ControlMaster` & `--attach`）/ `wss_client` / `deployer`（含原子升级与回滚）/ `tunnel` / `manager` 连接池与完整单测 + WSS E2E 测试。
3. **阶段 M3（桌面端后端 `HostHub` 与 `zf-cli`）**：用单窗口 `HostHub` + `host_rpc` + 联邦聚合命令取代多窗口 `AppRouter`；落地 `zf host` / `zf pair` / `zf serve --listen` / `zf ctl --host`。
4. **阶段 M4（前端核心多机底座与设置/主机中心）**：建设 `HostStore`、`api.forHost(hostId)`、复合流键 `${hostId}::${flowId}`；移除旧多窗口与全屏遮罩；落地「设置 → 远程与主机」、页内 Host 胶囊与「从本机复制」、侧栏多机项目树与底部统一主机枢纽、会话页端口转发 Popover。
5. **阶段 M5（联邦视图与跨机助手闭环）**：落地运行态势与决策收件箱联邦聚合、跨机助手列表 + `@主机名` 路由 + `BotConfig.remote` 策略 + 跨机协作群聊、Ops/Market/Studio 跨机操作及全量回归与浏览器双模式实景验收。

### 7.4 验收与测试矩阵

- **单元测试**：
  - `zf-remote`：`~/.ssh/config`（含 Include/通配符/引号）与 WSL UTF-16LE/中英文解析；`remotes.json → hosts.json` 迁移；`zf://pair?...` URI 编解码；状态机与退避间隔计算；原子升级与 `zf.prev` 回滚文件切换。
  - `zf-workbench`：`rcgen` 证书与 SPKI 指纹一致性；来源网段白名单矩阵（Loopback / RFC1918 / Tailscale / Public）；配对码过期、单次核销与 5 次防爆破锁定；设备 Token 哈希验证与吊销；Linux `/proc/net/tcp` 与 macOS/Windows 端口解析样本测试；PTY 64 KiB 环形缓冲截断与回放测试。
- **端到端集成测试**：
  1. **WSS 全链路闭环 E2E**：启动真实 TLS 1.3 `RemoteListener` → 客户端校验 SPKI 并用配对码配对 → 断开重连走 `/zf/v1/ws` → 执行 `register_workspace`/`list_workspaces` 与事件订阅 → 启动回环 TCP Echo 服务并通过 WSS 二进制帧完成端口转发收发 → 吊销设备后验证活跃连接立刻断开且重连返回 `4401`。
  2. **常驻 Daemon 脱离 E2E**：客户端通过 `zf serve --attach` 附着并打开 PTY 后强制断开通道，验证 `zf daemon` 进程保持存活且第二次附着能无损续接工作区状态与 PTY 缓冲输出。
  3. **单窗口 `HostHub` 隔离与联邦降级 E2E**：验证离线 `host_id` 调用 `host_rpc` 绝不回退 `local`；验证联邦查询中单机超时/失败时在线主机数据完整返回；验证 `zeroflow://host-event` 严格携带 `host_id`。
- **工程与界面验收**：
  - `cargo check -p zf-remote -p zf-workbench -p zf-cli -p zeroflow-desktop`（0 errors, 0 warnings）
  - `cargo test -p zf-remote -p zf-workbench -p zf-cli`（全部通过）
  - `cd apps/desktop && npx tsc --noEmit && npm run build`（0 errors）
  - 全量排查新增子进程拉起点均设置 `CREATE_NO_WINDOW`
  - `http://localhost:1420` 浏览器暗/亮双模式实景验收（对比度、间距、`0px` 顶栏对齐、无控制台错误、友好模型/运行时名展示）

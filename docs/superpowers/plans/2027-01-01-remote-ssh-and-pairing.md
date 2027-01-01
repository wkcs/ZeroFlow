# ZeroFlow SSH 与远程电脑配对连接重构实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 借鉴 Orca 与 Kettu 的多机远程架构，将 ZeroFlow 从「一主机一独立窗口 + 临时 stdio」彻底重构为「单窗口统一多机工作台 + 远端常驻 `zf daemon` 附着 + WSS 远程电脑配对直连 + 双通道端口转发 + 跨机助手与分层设置」。

**Architecture:** 新增零 Tauri 依赖的共享库 `crates/zf-remote` 统一封装主机配置（`hosts.json` + `zf-vault`）、SSH/WSL 复用与 `zf serve --attach` 传输、WSS 配对客户端（TLS 1.3 + SPKI Pinning）、二进制部署/原子升级回滚、双通道端口转发与 `HostManager` 连接池；在 `crates/zf-workbench` 扩展守护进程脱离、运维 RPC、跨平台端口探测与默认关闭的 WSS 被控监听器；桌面端用单窗口 `HostHub` + 统一 `host_rpc` + 联邦聚合命令取代多窗口 `AppRouter`，前端以 `HostStore` + `api.forHost(hostId)` + 复合键 `${hostId}::${flowId}` 支撑多机项目树、跨机助手与分层设置。

**Tech Stack:** Rust 2021 Workspace (`tokio`, `rustls`, `tokio-rustls` 0.26, `tokio-tungstenite` 0.26, `rcgen`, `ring`, `serde`, `clap`), Tauri v2, React 19, TypeScript, Vite, CSS Design Tokens (`tokens.css`).

## Global Constraints

- 对话、文档、设计说明与新增/修改的代码注释统一使用**中文**。
- **严禁跨机静默回退**：任何指定远端 `host_id` 的 RPC 在目标机离线或不存在时必须返回明确错误，绝不回退到 `local`。
- **默认零端口暴露红线**：被控端 WSS 监听器默认 `enabled = false`；默认来源网段策略仅放行 Loopback / RFC1918 私网 / Tailscale（`100.64.0.0/10`, `fd7a:115c:a1e0::/48`）；WSS 二进制端口转发目标严格限定远端环回地址（`127.0.0.1` / `::1`）。
- **零明文凭据落盘**：主控端配对 `device_token` 必须经 `zf_vault::SecretVault` 加密保管；被控端仅保存 `token_sha256`；跨机配置复制必须剥离敏感凭据。
- **Windows 无黑框子进程红线**：所有非测试代码的同步子进程统一经 `zf_vault::proc::hidden_command` 构造；所有异步 `tokio::process::Command` 统一在 `#[cfg(windows)]` 设置 `CREATE_NO_WINDOW`（`0x0800_0000`）或经 `zf_runtime_kit::proc::configure_isolated_command`。
- **协议版本号**：升级 `zf_workbench::protocol::PROTOCOL_VERSION` 为 `2`，`zf serve --info` 扩展返回 `supports_attach` / `daemon_running` / `daemon_pid` / `binary_path` / `has_prev_backup`。
- **React Hooks 与 Modern UI 铁律**：严禁在任何提前 `return` 后调用 Hook；严禁硬编码色值/阴影、低于 `11px` 字号、斜体、全大写大字距、`transition: all` 或装饰 Emoji；运行时与模型名一律按目标主机对应 `runtimeConfigs` 经 `runtimeDisplay.ts` 映射友好名；禁止主动 `git push`。

---

## File Structure

### 新建文件
- `crates/zf-workbench/src/ports.rs` — 跨平台监听端口探测（Linux `/proc/net/tcp*`、macOS `lsof`、Windows `hidden_command`）与工作区归属匹配
- `crates/zf-workbench/src/remote_listener.rs` — 被控端 WSS 监听器（`rcgen` 自签 TLS 1.3 + SPKI 指纹、来源网段守卫、短时配对码防爆破核销、设备表与即时吊销踢线、WS 文本/二进制隧道分流）
- `crates/zf-remote/Cargo.toml` — 独立共享远程核心 crate 清单
- `crates/zf-remote/src/lib.rs` — 公共导出
- `crates/zf-remote/src/model.rs` — `HostId`、`HostKind`、`HostRecord`、`HostStatusSnapshot`、`PairingUri`、`PortForwardRule`、`RemoteProbeResult`
- `crates/zf-remote/src/store.rs` — `~/.zeroflow/hosts.json` 持久化、`remotes.json` 幂等迁移、`SecretVault` 凭据存取
- `crates/zf-remote/src/discovery.rs` — `~/.ssh/config`（含 Include/first-match）与 Windows WSL 发行版发现
- `crates/zf-remote/src/ssh_wsl.rs` — SSH `ControlMaster`（Unix）/ Windows 降级命令构建、探活、`zf serve --attach` 流拉起
- `crates/zf-remote/src/wss_client.rs` — `SpkiPinnedVerifier`、配对握手 `/zf/v1/pair`、多地址探测与 `/zf/v1/ws` 双向通道（含二进制隧道帧收发）
- `crates/zf-remote/src/deployer.rs` — 缓存上传、URL 下载、无头源码 tar 编译、原子升级（`zf.new` → `zf.prev` → `zf`）与一键/自动回滚
- `crates/zf-remote/src/tunnel.rs` — 双通道统一端口转发管理器（SSH `-O forward`/`ssh -N -L` + WSS 二进制流）与断线恢复
- `crates/zf-remote/src/manager.rs` — `HostManager` 多机连接池、指数退避重连状态机、心跳、并发 RPC 与事件汇聚
- `crates/zf-remote/tests/wss_pairing_e2e.rs` — 真实 TLS 1.3 WSS 配对、RPC/事件、二进制端口转发、设备吊销踢线全链路 E2E 测试
- `crates/zf-cli/src/remote_cmd.rs` — `zf host` / `zf pair` 子命令与 `--host` 远程派发辅助
- `apps/desktop/src/stores/hostStore.ts` — 前端多机状态存储、`useHostStore` 与 `zeroflow://host-event` 订阅中心
- `apps/desktop/src/components/remote/HostScopeBar.tsx` — 页内紧凑 Host 选择胶囊条 +「从本机复制到此主机」操作组件
- `apps/desktop/src/components/remote/RemoteSettingsPane.tsx` — 「设置 → 远程与主机」双卡片管理中心（远程主机列表 + 本机被控与配对中心）
- `apps/desktop/src/components/remote/HostQuickPopover.tsx` — 侧栏底部统一「主机与远程」快捷状态弹层
- `apps/desktop/src/components/remote/PortsForwardPopover.tsx` — 远端会话端口自动探测与一键本地转发弹层
- `apps/desktop/src/components/remote/HostConnectionBanner.tsx` — 非阻塞远端断线/重连/诊断日志顶部横幅

### 修改与移除文件
- `Cargo.toml` — 新增 workspace member `crates/zf-remote` 与共享依赖 `rcgen`、`rustls`、`tokio-rustls`、`tokio-tungstenite`、`base64`、`if-addrs`
- `crates/zf-contracts/src/bot.rs` — `BotConfig` 新增可选 `[remote]` 配置节（`BotRemoteConfig { default_target_host, allowed_hosts }`）
- `crates/zf-workbench/Cargo.toml` & `crates/zf-workbench/src/lib.rs` — 挂接 `ports`、`remote_listener` 模块与依赖
- `crates/zf-workbench/src/daemon.rs` — 完善跨平台守护脱离（Unix `setsid()` / Windows detached flags）、挂载 `RemoteListenerController`、`daemon_logs` / `daemon_restart` / `daemon_stop`
- `crates/zf-workbench/src/terminal.rs` — 新增 `PtySessionSummaryDto` 与 `svc_pty_list()`
- `crates/zf-workbench/src/state.rs` — `WorkbenchBackend` 持有 `remote_listener: Arc<RemoteListenerController>`，支持热启停与优雅停机
- `crates/zf-workbench/src/server.rs` — 扩展 `server_info_json()` 与 `serve_io` 支持 `daemon_stop` / `daemon_restart` 语义
- `crates/zf-workbench/src/protocol.rs` — `PROTOCOL_VERSION = 2`，新增运维/端口/配对控制 RPC 路由
- `crates/zf-cli/Cargo.toml` & `crates/zf-cli/src/main.rs` — 接入 `zf-remote`，注册 `zf host`、`zf pair`、`zf serve --listen`、`zf ctl --host`
- `apps/desktop/src-tauri/Cargo.toml` — 引入 `zf-remote`
- `apps/desktop/src-tauri/src/state.rs` — 用单窗口 `HostHub` 取代多窗口 `AppRouter`
- `apps/desktop/src-tauri/src/commands.rs` — 移除多窗口命令，新增 `host_rpc`、主机/端口/配置复制命令与跨机联邦聚合命令
- `apps/desktop/src-tauri/src/lib.rs`、`single_instance.rs`、`plugin_protocol.rs`、`menu.rs` — 适配单窗口 `HostHub` 与 `zeroflow://host-event`
- 删除旧目录：`apps/desktop/src-tauri/src/remote/`（全部能力迁入 `crates/zf-remote`）
- `apps/desktop/src/types.ts` & `apps/desktop/src/api.ts` — 新增多机与配对类型、`api.forHost(hostId)` 及主机/联邦 API
- `apps/desktop/src/components/chat/flowSessionStore.ts` — 会话键升级为复合键 `makeFlowKey(hostId, flowId)`
- `apps/desktop/src/App.tsx` — 移除多窗口/全屏遮罩，落地多机项目树分组、统一主机枢纽、联邦数据与 `hostId` 路由
- `apps/desktop/src/views/SettingsView.tsx`、`ControlTowerView.tsx`、`ApprovalCenterView.tsx`、`AssistantsView.tsx`、`MarketView.tsx`、`OpsConsoleView.tsx`、`WorkflowStudioView.tsx`、`FlowDetailView.tsx`、`PlainChatView.tsx` — 适配分层设置、跨机联邦聚合、跨机助手与 `@主机名` 路由、端口转发
- 删除旧前端遮罩：`apps/desktop/src/components/remote/RemoteConnectionOverlay.tsx` 与改造/清理 `RemoteConnectModal.tsx`

---

## 阶段 M1：服务端底座增强（`crates/zf-workbench` & `crates/zf-contracts`）

### Task 1: Daemon 跨平台守护脱离、PTY 列表与运维 RPC

**Files:**
- Modify: `crates/zf-workbench/Cargo.toml`
- Modify: `crates/zf-workbench/src/daemon.rs`
- Modify: `crates/zf-workbench/src/terminal.rs`
- Modify: `crates/zf-workbench/src/server.rs`
- Modify: `crates/zf-workbench/src/protocol.rs`

**Interfaces:**
- Consumes: `WorkbenchBackend::attach_daemon_runtime`, `zf_vault::proc::hidden_command`
- Produces:
  - `zf_workbench::protocol::PROTOCOL_VERSION: u32 = 2`
  - `zf_workbench::terminal::PtySessionSummaryDto { session_id, cwd, shell, alive }`
  - `WorkbenchBackend::svc_pty_list(&self) -> Vec<PtySessionSummaryDto>`
  - `zf_workbench::daemon::DaemonLogsDto { log_path, lines, truncated }`
  - `WorkbenchBackend::svc_daemon_logs(&self, tail_lines: usize) -> Result<DaemonLogsDto, String>`
  - `WorkbenchBackend::svc_daemon_restart(&self, binary_path: Option<&str>) -> Result<serde_json::Value, String>`
  - `WorkbenchBackend::svc_daemon_stop(&self) -> Result<serde_json::Value, String>`
  - RPC methods: `pty_list`, `daemon_logs`, `daemon_restart`, `daemon_stop`

- [ ] **Step 1: 为 `daemon_logs`、守护脱离与 `pty_list` 编写失败测试**

在 `crates/zf-workbench/src/daemon.rs` 尾部 `#[cfg(test)] mod tests` 追加测试：
```rust
#[tokio::test]
async fn daemon_logs_returns_tail_and_marks_truncated() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("home");
    let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
    let backend = WorkbenchBackend::boot(data_dir.clone(), builtins).await.unwrap();

    let log_file = daemon_log_path(&data_dir);
    std::fs::create_dir_all(log_file.parent().unwrap()).unwrap();
    let lines: Vec<String> = (1..=30).map(|i| format!("line-{i}")).collect();
    std::fs::write(&log_file, lines.join("\n")).unwrap();

    let dto = backend.svc_daemon_logs(5).unwrap();
    assert!(dto.truncated);
    assert_eq!(dto.lines, vec!["line-26", "line-27", "line-28", "line-29", "line-30"]);

    let all = backend.svc_daemon_logs(100).unwrap();
    assert!(!all.truncated);
    assert_eq!(all.lines.len(), 30);
    backend.shutdown_shared().await;
}

#[tokio::test]
async fn pty_list_returns_active_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("home");
    let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
    let backend = WorkbenchBackend::boot(data_dir, builtins).await.unwrap();
    assert!(backend.svc_pty_list().await.is_empty());
    backend.shutdown_shared().await;
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p zf-workbench daemon_logs_returns_tail_and_marks_truncated pty_list_returns_active_sessions`
Expected: FAIL，提示 `svc_daemon_logs` 和 `svc_pty_list` 未定义。

- [ ] **Step 3: 实现守护进程跨平台脱离（Unix `setsid` / Windows detached flags）、`svc_pty_list`、运维 RPC 与扩展 `server_info_json`**

1. 在 `crates/zf-workbench/Cargo.toml` 为 Unix 增加 `libc = "0.2"`（在 `[target.'cfg(unix)'.dependencies]` 节下）。
2. 在 `crates/zf-workbench/src/daemon.rs`：
   - 升级 `DaemonStatusDto` 增加字段：`#[serde(default)] pub uptime_secs: u64`、`#[serde(default)] pub active_flows: usize`、`#[serde(default)] pub active_ptys: usize`、`#[serde(default)] pub binary_path: Option<String>`、`#[serde(default)] pub has_prev_backup: bool`。
   - 新增 `DaemonLogsDto { pub log_path: String, pub lines: Vec<String>, pub truncated: bool }`。
   - 在 `spawn_daemon_background` 构造子进程时增加脱离会话组设置：
     ```rust
     #[cfg(unix)]
     {
         use std::os::unix::process::CommandExt;
         // 脱离父 SSH 会话与控制终端，避免 SSH 断连发送 SIGHUP 终止常驻 daemon
         unsafe {
             cmd.pre_exec(|| {
                 if libc::setsid() == -1 {
                     return Err(std::io::Error::last_os_error());
                 }
                 Ok(())
             });
         }
     }
     #[cfg(windows)]
     {
         use std::os::windows::process::CommandExt;
         const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
         const DETACHED_PROCESS: u32 = 0x0000_0008;
         cmd.creation_flags(
             zf_vault::proc::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS,
         );
     }
     ```
   - 新增 `WorkbenchBackend::svc_daemon_logs(&self, tail_lines: usize) -> Result<DaemonLogsDto, String>`（上限 2000 行，文件不存在返回空列表）。
   - 新增 `WorkbenchBackend::svc_daemon_stop(&self) -> Result<serde_json::Value, String>`（若有挂载 `daemon_runtime`，向 `shutdown_tx` 发送 `true` 返回 `{"stopping": true}`；非 daemon 模式下返回明确错误 `"当前实例不是独立运行的 zf daemon"`）。
   - 新增 `WorkbenchBackend::svc_daemon_restart(&self, binary_path: Option<&str>) -> Result<serde_json::Value, String>`：解析目标二进制（默认 `resolve_daemon_binary()`），在独立脱离进程中拉起短暂等待旧 IPC 释放后再启动的 `zf daemon start --foreground --data-dir <dir>`（或通过子进程轮询等待旧进程退出 5 秒后接管），再向当前 `shutdown_tx` 发送 `true`。
3. 在 `crates/zf-workbench/src/terminal.rs` 新增 `PtySessionSummaryDto` 与 `WorkbenchBackend::svc_pty_list(&self) -> Vec<PtySessionSummaryDto>`。
4. 在 `crates/zf-workbench/src/server.rs` 扩展 `server_info_json(data_dir: Option<&Path>) -> serde_json::Value`（保持无参或默认路径兼容）：增加 `"protocol": PROTOCOL_VERSION`、`"supports_attach": true`、`"binary_path"`、`"has_prev_backup"`（检测同目录 `zf.prev` 是否存在）、`"daemon_running"` 与 `"daemon_pid"`（读取 `daemon.pid` 与 socket 存在态快速判断）。
5. 在 `crates/zf-workbench/src/protocol.rs` 将 `PROTOCOL_VERSION` 设为 `2`，并在 `dispatch_rpc` 增加 `pty_list`、`daemon_logs`、`daemon_restart`、`daemon_stop` 分支。

- [ ] **Step 4: 运行测试并校验全部 `zf-workbench` 测试通过**

Run: `cargo test -p zf-workbench`
Expected: PASS（新增测试与原有全部 `zf-workbench` 测试通过，0 warnings）。

- [ ] **Step 5: 提交 Task 1**

```bash
git add crates/zf-workbench/Cargo.toml crates/zf-workbench/src/daemon.rs crates/zf-workbench/src/terminal.rs crates/zf-workbench/src/server.rs crates/zf-workbench/src/protocol.rs
git commit -m "feat(workbench): 完善 daemon 跨平台脱离会话、PTY 列表与运维 RPC"
```

---

### Task 2: 跨平台监听端口探测（`zf-workbench::ports`）

**Files:**
- Create: `crates/zf-workbench/src/ports.rs`
- Modify: `crates/zf-workbench/src/lib.rs`
- Modify: `crates/zf-workbench/src/protocol.rs`

**Interfaces:**
- Consumes: `WorkbenchBackend::svc_list_workspaces`, `zf_vault::proc::hidden_command`
- Produces:
  - `zf_workbench::ports::ListeningPortDto { port: u16, bind_addr: String, pid: Option<u32>, process_name: Option<String>, command_preview: Option<String>, cwd: Option<String>, workspace_id: Option<String>, protocol_hint: String }`
  - `zf_workbench::ports::parse_linux_proc_net_tcp(content: &str, ipv6: bool) -> Vec<(String, u16, u64)>`
  - `zf_workbench::ports::parse_macos_lsof_output(content: &str) -> Vec<RawListeningPort>`
  - `zf_workbench::ports::parse_windows_netstat_output(content: &str) -> Vec<RawListeningPort>`
  - `WorkbenchBackend::svc_ports_list(&self, exclude_port: Option<u16>) -> Result<Vec<ListeningPortDto>, String>`
  - RPC method: `ports_list`

- [ ] **Step 1: 创建 `crates/zf-workbench/src/ports.rs` 并先编写三平台样本解析与工作区匹配测试**

```rust
//! 跨平台活跃监听 TCP 端口探测器（供远端端口自动发现与一键转发使用）。

use std::collections::{BTreeMap, HashMap};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::state::WorkbenchBackend;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ListeningPortDto {
    pub port: u16,
    pub bind_addr: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub process_name: Option<String>,
    #[serde(default)]
    pub command_preview: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
    pub protocol_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawListeningPort {
    pub port: u16,
    pub bind_addr: String,
    pub pid: Option<u32>,
    pub process_name: Option<String>,
    pub command_preview: Option<String>,
    pub cwd: Option<String>,
}

/// 推断端口协议提示：常见 Web 开发端口标为 `http`，其余标为 `tcp`。
pub fn infer_protocol_hint(port: u16, process_name: Option<&str>) -> String {
    let proc_lower = process_name.unwrap_or("").to_ascii_lowercase();
    let web_proc = ["node", "vite", "next", "bun", "deno", "python", "uvicorn", "gunicorn", "nginx", "caddy", "ruby", "rails", "php", "go", "cargo", "trunk"]
        .iter()
        .any(|k| proc_lower.contains(k));
    if matches!(port, 80 | 443 | 3000..=3999 | 4000..=4999 | 5000..=5999 | 8000..=8999 | 9000..=9099) || web_proc {
        "http".to_string()
    } else {
        "tcp".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_proc_net_tcp_listen_entries() {
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1435 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 98765 1 0000000000000000 100 0 0 10 0
   1: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000000000000000 100 0 0 10 0
   2: 0100007F:1435 0100007F:C350 01 00000000:00000000 00:00000000 00000000  1000        0 11111 1 0000000000000000 100 0 0 10 0
";
        let parsed = parse_linux_proc_net_tcp(sample, false);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], ("127.0.0.1".to_string(), 5173, 98765));
        assert_eq!(parsed[1], ("0.0.0.0".to_string(), 3000, 12345));
    }

    #[test]
    fn parses_macos_lsof_machine_output() {
        let sample = "p12345\ncnode\nn127.0.0.1:5173\np67890\ncpython3\nn[::1]:8000\n";
        let parsed = parse_macos_lsof_output(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].bind_addr, "127.0.0.1");
        assert_eq!(parsed[0].pid, Some(12345));
        assert_eq!(parsed[0].process_name.as_deref(), Some("node"));
        assert_eq!(parsed[1].port, 8000);
        assert_eq!(parsed[1].bind_addr, "::1");
    }

    #[test]
    fn parses_windows_netstat_listening_rows() {
        let sample = "\
Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       4120
  TCP    [::]:3000              [::]:0                 LISTENING       8804
  TCP    127.0.0.1:5173         127.0.0.1:52010        ESTABLISHED     4120
";
        let parsed = parse_windows_netstat_output(sample);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].port, 5173);
        assert_eq!(parsed[0].pid, Some(4120));
        assert_eq!(parsed[1].port, 3000);
        assert_eq!(parsed[1].bind_addr, "::");
    }
}
```

- [ ] **Step 2: 挂接模块并运行测试确认编译失败**

在 `crates/zf-workbench/src/lib.rs` 声明 `pub mod ports;`，运行：
Run: `cargo test -p zf-workbench ports::tests`
Expected: FAIL（`parse_linux_proc_net_tcp` 等函数尚未实现）。

- [ ] **Step 3: 实现跨平台解析与实时采集及 `svc_ports_list` / `ports_list` RPC**

在 `crates/zf-workbench/src/ports.rs` 完成：
1. `parse_linux_proc_net_tcp(content: &str, ipv6: bool) -> Vec<(String, u16, u64)>`：过滤 `st == "0A"`，按小端序解析 IPv4（4 字节逆序）或 IPv6（4 组 32 位小端 word）及 16 位十六进制端口与 inode。
2. `parse_macos_lsof_output(content: &str) -> Vec<RawListeningPort>`：逐行解析 `-F pcn` 输出，分离 `[ipv6]:port` / `*:port` / `ip:port`。
3. `parse_windows_netstat_output(content: &str) -> Vec<RawListeningPort>`：过滤 `LISTENING`（兼容英文及中文本地化如第 4 列状态词），提取地址、端口、PID。
4. 平台实时探测函数 `collect_raw_listening_ports() -> Vec<RawListeningPort>`：
   - Linux：读 `/proc/net/tcp`、`/proc/net/tcp6`，遍历 `/proc/<pid>/fd` 建立 `socket:[inode] -> pid` 映射，读取 `/proc/<pid>/comm`、`/proc/<pid>/cmdline`、`/proc/<pid>/cwd`；
   - macOS：调用 `zf_vault::proc::hidden_command("lsof").args(["-nP", "-iTCP", "-sTCP:LISTEN", "-F", "pcn"])` 与按需批量 `lsof -a -p <pids> -d cwd -Fn`；
   - Windows：调用 `zf_vault::proc::hidden_command("netstat").args(["-ano", "-p", "TCP"])`。
5. `WorkbenchBackend::svc_ports_list(&self, exclude_port: Option<u16>) -> Result<Vec<ListeningPortDto>, String>`：去重同端口（优先保留带 PID/process_name 的条目）、过滤 `exclude_port` 与常见系统噪声进程（`ControlCe`, `rapportd`, `mDNSResponder`, `systemd-resolve`）、按 `cwd` 前缀匹配已注册 `workspaces` 填充 `workspace_id`，按端口号升序返回。
6. 在 `crates/zf-workbench/src/protocol.rs` 注册 `"ports_list"` RPC（自动传入当前 `remote_listener` 活跃端口作为 `exclude_port`）。

- [ ] **Step 4: 运行端口模块单测确认全部通过**

Run: `cargo test -p zf-workbench ports::tests`
Expected: PASS（3 个三平台解析测试全部通过）。

- [ ] **Step 5: 提交 Task 2**

```bash
git add crates/zf-workbench/src/ports.rs crates/zf-workbench/src/lib.rs crates/zf-workbench/src/protocol.rs
git commit -m "feat(workbench): 实现跨平台活跃监听端口探测与 ports_list RPC"
```

---

### Task 3: 被控端 WSS 监听器、TLS 1.3 + SPKI、配对码认证与二进制隧道（`zf-workbench::remote_listener`）

**Files:**
- Modify: `Cargo.toml`
- Modify: `crates/zf-workbench/Cargo.toml`
- Create: `crates/zf-workbench/src/remote_listener.rs`
- Modify: `crates/zf-workbench/src/state.rs`
- Modify: `crates/zf-workbench/src/daemon.rs`
- Modify: `crates/zf-workbench/src/lib.rs`
- Modify: `crates/zf-workbench/src/protocol.rs`

**Interfaces:**
- Consumes: `WorkbenchBackend`, `serve_io`, `WireMessage`, `ring`, `rustls`, `tokio-rustls`, `tokio-tungstenite`, `rcgen`
- Produces:
  - `zf_workbench::remote_listener::AccessScope` (`LoopbackOnly` | `PrivateAndTailscale` | `AllowPublic`)
  - `zf_workbench::remote_listener::RemoteAccessConfig`
  - `zf_workbench::remote_listener::RemoteAccessStatusDto`
  - `zf_workbench::remote_listener::PairingSessionDto { uri, short_code, spki_sha256, expires_at, addresses }`
  - `zf_workbench::remote_listener::PairedDeviceDto { device_id, device_name, client_os, client_arch, paired_at, last_seen_at, online, revoked_at }`
  - `zf_workbench::remote_listener::RemoteListenerController`
  - `zf_workbench::remote_listener::is_ip_allowed(ip: IpAddr, scope: AccessScope) -> bool`
  - 二进制端口隧道帧编解码：`TunnelFrame { Open, OpenOk, OpenErr, Data, Close }`（`[op:1B][stream_id:4B BE][payload]`）
  - RPC methods: `remote_access_status`, `remote_access_configure`, `remote_access_create_pairing`, `remote_access_list_devices`, `remote_access_revoke_device`, `remote_access_reset_identity`

- [ ] **Step 1: 在根 `Cargo.toml` 和 `crates/zf-workbench/Cargo.toml` 声明共享依赖**

在根 `Cargo.toml` `[workspace.dependencies]` 增加：
```toml
base64 = "0.22"
if-addrs = "0.13"
rcgen = "0.13"
rustls = { version = "0.23", default-features = false, features = ["ring", "std", "tls12"] }
rustls-pki-types = "1"
tokio-rustls = { version = "0.26", default-features = false, features = ["ring", "tls12"] }
tokio-tungstenite = "0.26"
```
并在 `crates/zf-workbench/Cargo.toml` 引用以上 workspace 依赖。

- [ ] **Step 2: 编写 `remote_listener.rs` 核心安全规则单元测试（先红灯）**

创建 `crates/zf-workbench/src/remote_listener.rs` 顶部骨架与测试：
```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn access_scope_filters_ips_strictly() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let lan: IpAddr = "192.168.1.25".parse().unwrap();
        let ts: IpAddr = "100.88.12.5".parse().unwrap();
        let pub_ip: IpAddr = "8.8.8.8".parse().unwrap();

        assert!(is_ip_allowed(lo, AccessScope::LoopbackOnly));
        assert!(!is_ip_allowed(lan, AccessScope::LoopbackOnly));

        assert!(is_ip_allowed(lo, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(lan, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(ts, AccessScope::PrivateAndTailscale));
        assert!(!is_ip_allowed(pub_ip, AccessScope::PrivateAndTailscale));

        assert!(is_ip_allowed(pub_ip, AccessScope::AllowPublic));
    }

    #[test]
    fn pairing_code_single_use_and_locks_after_five_failures() {
        let mut mgr = PairingState::default();
        let created = mgr.issue(600);
        // 错误 5 次立即锁定
        for _ in 0..5 {
            assert!(mgr.verify_and_consume("wrong-code").is_err());
        }
        // 即便输入正确码也必须被拒
        assert!(mgr.verify_and_consume(&created.secret).is_err());

        // 重新签发可成功核销一次，二次复用失败
        let second = mgr.issue(600);
        assert!(mgr.verify_and_consume(&second.secret).is_ok());
        assert!(mgr.verify_and_consume(&second.secret).is_err());
    }

    #[test]
    fn tunnel_frame_roundtrip_and_loopback_target_validation() {
        let open = TunnelFrame::Open {
            stream_id: 42,
            host: "127.0.0.1".into(),
            port: 5173,
        };
        let encoded = open.encode();
        assert_eq!(TunnelFrame::decode(&encoded).unwrap(), open);
        assert!(is_allowed_tunnel_target("127.0.0.1"));
        assert!(is_allowed_tunnel_target("::1"));
        assert!(is_allowed_tunnel_target("localhost"));
        assert!(!is_allowed_tunnel_target("192.168.1.1"));
        assert!(!is_allowed_tunnel_target("10.0.0.2"));
    }

    #[test]
    fn self_signed_cert_generates_stable_spki_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
        let id2 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
        assert_eq!(id1.spki_sha256, id2.spki_sha256);
        assert_eq!(id1.spki_sha256.len(), 64);
    }
}
```

- [ ] **Step 3: 运行测试确认失败**

Run: `cargo test -p zf-workbench remote_listener::tests`
Expected: FAIL（尚未实现对应类型与函数）。

- [ ] **Step 4: 完整实现 `remote_listener.rs` 并挂载到 `WorkbenchBackend`、`daemon.rs` 与 `protocol.rs`**

在 `crates/zf-workbench/src/remote_listener.rs` 实现：
1. **TLS 身份管理**：
   - `load_or_create_tls_identity(data_dir, host_name)`：如 `$ZF_HOME/tls/server.crt` 与 `server.key` 存在则加载，否则通过 `rcgen` 生成 ECDSA P-256 自签证书（SAN 含 `localhost`、`127.0.0.1`、`::1`、`host_name` 与所有本机非环回 IP），写盘并设 Unix `0600` 权限；
   - 解析 DER 证书提取 X.509 `SubjectPublicKeyInfo` 字节并计算 SHA-256 十六进制指纹 `spki_sha256`（写纯 Rust 极简 DER TLV 解析抽取 TBSCertificate 第 7 个字段 SPKI，同时加单元测试对照 `rcgen` 生成的 `KeyPair::public_key_der()` 确保字节级一致！）。
2. **网段与隧道目标安全检查**：
   - `is_ip_allowed(ip, scope)`：精确判定 Loopback、RFC1918（`10/8`, `172.16/12`, `192.168/16`）、IPv6 Link-Local (`fe80::/10`)/ULA (`fc00::/7`)、Tailscale（`100.64.0.0/10` 即 `(octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)`，IPv6 `fd7a:115c:a1e0::/48`）。
   - `is_allowed_tunnel_target(host)`：仅放行 `127.0.0.1`、`::1`、`localhost`。
3. **网卡地址探测**：
   - `discover_advertisable_addrs(port: u16) -> Vec<String>`：使用 `if_addrs::get_if_addrs()` 枚举活跃非环回网卡，按「Tailscale IPv4 → 私网 IPv4 → IPv6 ULA」排序去重。
4. **配对状态机与设备表**：
   - `PairingState`：32 字节随机高熵密钥（`ring::rand::SystemRandom` + Base64URL），8 位分组短码（如 `ABCD-EFGH`），`ring::constant_time::verify_slices_are_equal` 校验，5 次失败即作废并设 30 秒冷却。
   - `$ZF_HOME/paired_devices.json`：仅保存 `token_sha256`（绝不存明文）；`revoke_device(device_id)` 写 `revoked_at` 并向该设备所有活跃会话的 `watch::Sender<bool>` 发出立即断线信号（关闭码 `4401`）。
5. **WSS 连接处理与双流桥接**：
   - TCP accept → `is_ip_allowed` 校验 → `TlsAcceptor::accept` → `tokio_tungstenite::accept_hdr_async` 解析路径与请求头：
     - `GET /zf/v1/pair`：接收首条文本 JSON `{ code, client_name, client_os, client_arch }` → 核销配对码 → 颁发 `{ ok, device_id, device_token, instance_id, host_info }` 后关闭。
     - `GET /zf/v1/ws`：校验 `Authorization: Bearer <token>` + `X-ZF-Device-Id` → 通过后创建一对 `tokio::io::duplex(256 * 1024)` 桥接 `crate::server::serve_io(backend, srv_r, srv_w)`：
       - **文本帧优先通道**：客户端 WS 文本帧写入 `duplex` 供 `serve_io` 处理；`serve_io` 输出的 `WireMessage` 帧以高优先级通过 WS 文本帧回传；
       - **二进制隧道通道**：处理 `TunnelFrame::Open/Data/Close`（校验 `is_allowed_tunnel_target` 后异步 `TcpStream::connect((host, port))`，单流发送队列限 8 帧 × 32 KiB = 256 KiB 背压保护），断开时清理该连接全部活跃流。
6. **热启停控制器 `RemoteListenerController`**：
   - 挂载在 `WorkbenchBackend`（`state.rs`），`boot()` 时读取 `remote_access.json`，仅当 `enabled == true` 且当前进程允许承载监听时启动；`shutdown_shared()` 时自动停止监听。
   - 在 `protocol.rs` 注册 `remote_access_*` 6 个 RPC 方法。

- [ ] **Step 5: 运行单元测试与真实环回 WSS 冒烟测试验证通过**

Run: `cargo test -p zf-workbench`
Expected: PASS（0 errors, 0 warnings）。

- [ ] **Step 6: 提交 Task 3**

```bash
git add Cargo.toml crates/zf-workbench/Cargo.toml crates/zf-workbench/src/remote_listener.rs crates/zf-workbench/src/state.rs crates/zf-workbench/src/daemon.rs crates/zf-workbench/src/lib.rs crates/zf-workbench/src/protocol.rs
git commit -m "feat(workbench): 实现默认关闭的 TLS 1.3 WSS 远程配对监听器与二进制端口隧道"
```

---

## 阶段 M2：共享远程核心库 `crates/zf-remote`

### Task 4: 创建 `crates/zf-remote` 模型、持久化、旧配置迁移与 SSH/WSL 发现

**Files:**
- Modify: `Cargo.toml`
- Create: `crates/zf-remote/Cargo.toml`
- Create: `crates/zf-remote/src/lib.rs`
- Create: `crates/zf-remote/src/model.rs`
- Create: `crates/zf-remote/src/store.rs`
- Create: `crates/zf-remote/src/discovery.rs`

**Interfaces:**
- Consumes: `zf_vault::SecretVault`, `zf_vault::proc::hidden_command`, `zf_workbench::HostInfoDto`, `zf_workbench::daemon::DaemonStatusDto`
- Produces:
  - `zf_remote::model::{LOCAL_HOST_ID, HostKind, HostRecord, HostConfigInput, PairingUri, HostConnectionPhase, HostStatusSnapshot, PortForwardRule, PortForwardStatus, HostInventoryDto, RemoteProbeResult}`
  - `zf_remote::store::HostConfigStore`（含 `list`, `get`, `save_ssh_or_wsl`, `save_paired`, `delete`, `get_paired_token`, `mark_connected`, `update_last_reachable_addr`）
  - `zf_remote::discovery::{discover_ssh_config_hosts, discover_wsl_distros, SshConfigHost, WslDistroInfo}`

- [ ] **Step 1: 在根 `Cargo.toml` 注册 `crates/zf-remote` 并创建 `Cargo.toml`、`model.rs`、`store.rs`、`discovery.rs` 及单元测试**

核心测试覆盖：
1. `PairingUri::parse` 与 `to_uri()` 往返编解码（含 `url` 反代参数与多个 `addrs`、特殊字符 `name` URL 编解码、非法 scheme 拒绝）；
2. `HostConfigStore` 首次加载时自动将旧 `remotes.json` 幂等迁移到 `hosts.json` 并保留旧文件；
3. `save_paired` 将 `device_token` 加密写入 `SecretVault`，`hosts.json` 磁盘内容绝不包含明文 token，删除主机时同步清理保险箱密钥；
4. `discover_ssh_config_hosts`（Include 递归、通配符过滤、引号、行内注释）与 `parse_wsl_list_verbose`（中英文表头、UTF-16LE、过滤 `docker-desktop`）。

- [ ] **Step 2: 实现并运行 `cargo test -p zf-remote`**

Run: `cargo test -p zf-remote`
Expected: PASS（模型、迁移、加密存储与发现测试全部通过）。

- [ ] **Step 3: 提交 Task 4**

```bash
git add Cargo.toml crates/zf-remote/
git commit -m "feat(remote): 创建共享库 zf-remote 并实现主机模型、迁移存储与 SSH/WSL 发现"
```

---

### Task 5: SSH/WSL 传输层（`ControlMaster` + `zf serve --attach`）与原子部署/升级/回滚

**Files:**
- Create: `crates/zf-remote/src/ssh_wsl.rs`
- Create: `crates/zf-remote/src/deployer.rs`
- Modify: `crates/zf-remote/src/lib.rs`

**Interfaces:**
- Consumes: `zf_remote::model::{HostKind, HostRecord, RemoteProbeResult}`, `zf_vault::proc::CREATE_NO_WINDOW`, `zf_remote::discovery::discover_wsl_distros`
- Produces:
  - `zf_remote::ssh_wsl::{posix_shell_quote, control_socket_path, build_remote_shell_command, build_remote_shell_command_compressed, close_control_master, probe_remote, spawn_remote_attach, ProbeOutcome}`
  - `zf_remote::deployer::{expected_local_binary_path, find_local_server_binary, deploy_binary_to_remote, upgrade_remote_binary_atomic, rollback_remote_binary_atomic, download_binary_from_url_on_remote, sync_and_build_on_remote, pull_binary_to_local_cache, try_build_via_local_wsl_for_linux_ssh, LogCallback}`

- [ ] **Step 1: 编写 `ssh_wsl.rs` 与 `deployer.rs` 单元测试（含 ControlMaster 路径生成、原子升级/回滚脚本校验与无头 tar 打包）**

```rust
#[test]
fn ssh_command_enables_control_master_on_unix_and_sets_keepalive() {
    let host = HostRecord::sample_ssh("prod", "10.0.0.5");
    let data_dir = tempfile::tempdir().unwrap();
    let args = build_ssh_base_args(&host, data_dir.path(), false);
    assert!(args.windows(2).any(|w| w == ["-o", "ServerAliveInterval=15"]));
    #[cfg(unix)]
    assert!(args.windows(2).any(|w| w == ["-o", "ControlMaster=auto"]));
    #[cfg(windows)]
    assert!(!args.iter().any(|a| a.contains("ControlMaster")));
}

#[test]
fn atomic_upgrade_script_backs_up_prev_before_replace() {
    let script = build_atomic_upgrade_script();
    let cp_idx = script.find("zf.prev").unwrap();
    let mv_idx = script.find("mv -f \"$TMP\" \"$BIN\"").unwrap();
    assert!(cp_idx < mv_idx, "升级脚本必须先备份 zf.prev 再原子覆盖 zf");
}
```

- [ ] **Step 2: 实现 `ssh_wsl.rs` 与 `deployer.rs`**

核心要点：
1. `ssh_wsl.rs`：
   - Unix 上在 `<data_dir>/ssh-ctl/<blake3_16hex>.sock` 自动启用 `ControlMaster=auto`、`ControlPath=...`、`ControlPersist=600`（创建目录 `0700`）；Windows 严格跳过 `ControlMaster` 并全部设置 `CREATE_NO_WINDOW`。
   - `probe_remote`：解析 `zf serve --info` 扩展 JSON 字段（`protocol`, `version`, `supports_attach`, `daemon_running`, `daemon_pid`, `has_prev_backup`）。
   - `spawn_remote_attach`：清除本地 ZeroFlow 环境变量后执行 `exec '<bin>' serve --attach [--data-dir '<dir>']`（不再使用 `--stdio`）。
   - `close_control_master`：Unix 下静默执行 `ssh -S <sock> -O exit` 清理连接。
2. `deployer.rs`：
   - 继承并优化现有四级部署逻辑（缓存上传 / URL 下载 / 自定义命令 / 无头源码同步编译 + 自动回传缓存）；
   - 新增 `upgrade_remote_binary_atomic(host, data_dir, local_bin, log)`：上传至 `zf.new` → `chmod 700` → 执行 `zf.new serve --info` 验证成功 → 若原 `zf` 存在则 `cp -f zf zf.prev` → 原子 `mv -f zf.new zf`；
   - 新增 `rollback_remote_binary_atomic(host, data_dir, log)`：校验 `zf.prev` 存在且 `zf.prev serve --info` 通过 → `mv -f zf.prev zf`。

- [ ] **Step 3: 运行 `cargo test -p zf-remote` 确认全部通过**

Run: `cargo test -p zf-remote`
Expected: PASS。

- [ ] **Step 4: 提交 Task 5**

```bash
git add crates/zf-remote/src/ssh_wsl.rs crates/zf-remote/src/deployer.rs crates/zf-remote/src/lib.rs
git commit -m "feat(remote): 实现 SSH ControlMaster 复用、zf serve --attach 与原子升级回滚"
```

---

### Task 6: WSS 配对客户端（SPKI Pinning）与双通道端口转发引擎（`wss_client.rs` & `tunnel.rs`）

**Files:**
- Create: `crates/zf-remote/src/wss_client.rs`
- Create: `crates/zf-remote/src/tunnel.rs`
- Modify: `crates/zf-remote/src/lib.rs`

**Interfaces:**
- Consumes: `zf_remote::model::{HostRecord, PairingUri, PortForwardRule}`, `zf_workbench::remote_listener::TunnelFrame`, `zf_workbench::protocol::WireMessage`
- Produces:
  - `zf_remote::wss_client::{SpkiPinnedVerifier, PairHandshakeResult, pair_with_remote, connect_wss_session, WssSessionHandle, WssTunnelBridge}`
  - `zf_remote::tunnel::{TunnelManager, ActiveForwardDto}`

- [ ] **Step 1: 实现 `wss_client.rs`**

核心逻辑：
1. `SpkiPinnedVerifier`（实现 `rustls::client::danger::ServerCertVerifier`）：
   - 对服务端证书 DER 字节调用与 `zf-workbench::remote_listener` 相同的 SPKI SHA-256 算法，恒定时间比对 `expected_spki_sha256`；不匹配时返回包含 `"SPKI_MISMATCH"` 哨兵的明确错误；
   - 签名算法校验委托给 `rustls::crypto::verify_tls12_signature` / `verify_tls13_signature`（使用 `rustls::crypto::ring::default_provider()`），确保握手真实性而非盲目信任证书！
2. 双校验模式：
   - 候选地址为 `url=wss://<domain>` 时构造标准系统根证书 TLS 配置，并在握手响应强校验 `instance_id == expected_instance_id`；
   - 候选地址为 `addrs` 直连 `ip:port` 时使用 `SpkiPinnedVerifier`。
3. `pair_with_remote(uri, client_name) -> Result<(PairHandshakeResult, String)>`：按 `url -> addrs` 顺序依次尝试连接 `/zf/v1/pair`（每候选超时 6 秒），发送 `{ code, client_name, client_os, client_arch }`，返回颁发的 `device_id`、`device_token`、`host_info` 及成功连通地址。
4. `connect_wss_session(host, device_token) -> Result<WssSessionHandle>`：连接 `/zf/v1/ws`（优先尝试 `last_reachable_addr`，失败后遍历候选 `addrs`），携带 `Authorization: Bearer <token>` 与 `X-ZF-Device-Id: <device_id>`；分离文本帧通道（`WireMessage` 收发）与二进制隧道通道（`WssTunnelBridge`），收到 WS 关闭码 `4401` 时返回 `TOKEN_REVOKED`。

- [ ] **Step 2: 实现 `tunnel.rs`（双通道统一端口转发管理器）**

核心逻辑：
1. `TunnelManager` 按 `host_id` 管理所有活跃端口转发规则（`rule_id -> ActiveTunnelHandle`）。
2. 自动端口选择：若 `local_port == 0` 或目标本地端口已被占用，优先绑定 `127.0.0.1:0` 获取系统空闲端口并返回实际 `local_port`。
3. **SSH 转发**：
   - Unix 且存在可用 ControlMaster 时执行 `ssh -S <sock> -O forward -L 127.0.0.1:<local>:127.0.0.1:<remote> <dest>`，停止时执行 `-O cancel`；
   - Windows 或 ControlMaster 不可用时拉起受控 `ssh -N -T -o ExitOnForwardFailure=yes -L ...`（`CREATE_NO_WINDOW` + `kill_on_drop(true)`）。
4. **WSS 转发**：
   - 绑定本地 `TcpListener::bind(("127.0.0.1", local_port))`，每接入本地连接即通过 `WssTunnelBridge` 分配递增 `stream_id`，发送 `TunnelFrame::Open { host: "127.0.0.1", port: remote_port }`，收到 `OpenOk` 后双向转发 TCP 字节流（单块最大 32 KiB），断开时发送 `TunnelFrame::Close`。
5. `restore_for_host(host_id, ...)`：主机重连后自动重建全部 `auto_restore == true` 的转发规则。

- [ ] **Step 3: 编写单元测试覆盖 SPKI 匹配/错配拒绝、候选地址排序与本地端口绑定**

Run: `cargo test -p zf-remote`
Expected: PASS。

- [ ] **Step 4: 提交 Task 6**

```bash
git add crates/zf-remote/src/wss_client.rs crates/zf-remote/src/tunnel.rs crates/zf-remote/src/lib.rs
git commit -m "feat(remote): 实现 TLS SPKI Pinning WSS 客户端与 SSH/WSS 双通道端口转发"
```

---

### Task 7: `HostManager` 多机连接池、指数退避重连与真实 WSS 全链路 E2E 测试

**Files:**
- Create: `crates/zf-remote/src/manager.rs`
- Modify: `crates/zf-remote/src/lib.rs`
- Create: `crates/zf-remote/tests/wss_pairing_e2e.rs`

**Interfaces:**
- Consumes: `HostConfigStore`, `SshWslTransport`, `WssTransport`, `Deployer`, `TunnelManager`
- Produces:
  - `zf_remote::manager::{HostManager, HostEventEnvelope, HostStatusEvent}`
  - Methods on `HostManager`: `new`, `store`, `subscribe_events`, `list_inventory`, `connect`, `disconnect`, `reconnect_now`, `call`, `call_typed`, `test_connection`, `upgrade_remote`, `rollback_remote`, `daemon_action`, `list_ports`, `start_port_forward`, `stop_port_forward`, `list_port_forwards`, `shutdown_all`

- [ ] **Step 1: 实现 `crates/zf-remote/src/manager.rs`**

核心职责：
1. 为每台已连接/连接中远端主机维护独立 `ManagedHostSlot`（状态快照 `HostStatusSnapshot`、连接任务 epoch、RPC `out_tx` / `pending` / `pongs`、可选 `WssTunnelBridge`、退避重连计数器）。
2. **明确断开语义**：`disconnect(host_id)` / `shutdown_all()` 递增 epoch、中止本地收发协程、停止该主机端口转发，**绝不向远端发送 `shutdown` RPC**！
3. **指数退避自动重连**：`Connected` 状态意外中断（EOF 或连续 2 次 15s 心跳超时）自动进入 `Reconnecting`，按 `1s -> 2s -> 4s -> 8s -> 15s -> 30s`（±20% 抖动）重连；遇到 `AUTH_FAILED` / `TOKEN_REVOKED` / `SPKI_MISMATCH` / `PROTOCOL_MISMATCH` 立即停在 `Error` 不循环重试。
4. **重连现场恢复**：收到新连接 `Ready` 后更新 `host_info`、检查版本差异设 `upgrade_available: bool`、恢复该主机所有 `auto_restore` 端口转发，并广播 `HostEventEnvelope { host_id, event: "zeroflow://host-status", payload }`。
5. **一键升级与失败自动回滚**：`upgrade_remote` 先查 `daemon_status`，若 `active_flows > 0 && !force` 返回 `CONFIRM_ACTIVE_FLOWS`；确认后调用 `upgrade_remote_binary_atomic` + `daemon_restart` + 等待 15s 内重新握手成功，失败则自动调用 `rollback_remote_binary_atomic` 并恢复旧服务。

- [ ] **Step 2: 编写真实 TLS 1.3 WSS 全链路 E2E 集成测试 `crates/zf-remote/tests/wss_pairing_e2e.rs`**

测试必须端到端验证全部 5 个闭环场景：
1. 启动真实 `WorkbenchBackend` + `RemoteListenerController`（绑定 `127.0.0.1:0`、生成真实自签证书与 SPKI 指纹）；
2. 创建配对码并用 `HostManager::add_paired_host` 完成 SPKI 校验 + 配对，确认 `device_token` 存入 `SecretVault` 且 `hosts.json` 零明文；
3. 错误的 SPKI 指纹连接必须被 `SPKI_MISMATCH` 立即阻断；
4. 配对后通过 `HostManager::connect` 建立 `/zf/v1/ws`，调用 `register_workspace` / `list_workspaces` 往返正常，收到带正确 `host_id` 的 `zeroflow://workspace-updated` 事件；
5. 启动本地 TCP Echo 服务器，通过 `HostManager::start_port_forward` 走 **WSS 二进制帧隧道** 收发验证字节完全一致；同时验证非 loopback 目标被服务端安全拒绝；
6. 被控端调用 `remote_access_revoke_device` 吊销该设备，验证活跃连接立刻断开且状态转入 `TOKEN_REVOKED` 不再重连。

- [ ] **Step 3: 运行完整 `zf-remote` 测试套件（含 WSS 全链路 E2E）**

Run: `cargo test -p zf-remote -- --nocapture`
Expected: PASS（全部单元测试与 WSS 全链路 E2E 通过）。

- [ ] **Step 4: 提交 Task 7**

```bash
git add crates/zf-remote/src/manager.rs crates/zf-remote/src/lib.rs crates/zf-remote/tests/wss_pairing_e2e.rs
git commit -m "feat(remote): 实现 HostManager 多机连接池、指数退避重连与 WSS 全链路 E2E 测试"
```

---

## 阶段 M3：桌面端单窗口 `HostHub` 与 `zf-cli` 对齐

### Task 8: 桌面端用单窗口 `HostHub` 取代多窗口 `AppRouter` 并新增 `host_rpc` / 联邦聚合 / 跨机配置复制

**Files:**
- Modify: `apps/desktop/src-tauri/Cargo.toml`
- Modify: `apps/desktop/src-tauri/src/state.rs`
- Modify: `apps/desktop/src-tauri/src/commands.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`
- Modify: `apps/desktop/src-tauri/src/single_instance.rs`
- Modify: `apps/desktop/src-tauri/src/plugin_protocol.rs`
- Modify: `apps/desktop/src-tauri/src/menu.rs`
- Delete: `apps/desktop/src-tauri/src/remote/`（全部 7 个旧文件）

**Interfaces:**
- Consumes: `zf_remote::HostManager`, `zf_workbench::protocol::dispatch_rpc`
- Produces (Tauri Commands):
  - `host_rpc(host_id: String, method: String, params: serde_json::Value) -> Result<serde_json::Value, String>`
  - `hosts_list_inventory() -> Result<HostInventoryDto, String>`
  - `hosts_save_ssh(input: HostConfigInput) -> Result<HostRecord, String>`
  - `hosts_pair_add(uri: String, name_override: Option<String>) -> Result<HostRecord, String>`
  - `hosts_delete(host_id: String) -> Result<(), String>`
  - `hosts_connect(host_id: String) -> Result<HostStatusSnapshot, String>`
  - `hosts_disconnect(host_id: String) -> Result<HostStatusSnapshot, String>`
  - `hosts_test_connection(input: HostConfigInput) -> Result<RemoteProbeResult, String>`
  - `hosts_upgrade_remote(host_id: String, local_bin: Option<String>, force: Option<bool>) -> Result<serde_json::Value, String>`
  - `hosts_rollback_remote(host_id: String) -> Result<serde_json::Value, String>`
  - `hosts_daemon_action(host_id: String, action: String, tail_lines: Option<usize>) -> Result<serde_json::Value, String>`
  - `hosts_list_ports(host_id: String) -> Result<Vec<ListeningPortDto>, String>`
  - `hosts_forward_port(host_id: String, remote_port: u16, local_port: Option<u16>, auto_restore: Option<bool>) -> Result<ActiveForwardDto, String>`
  - `hosts_stop_forward(host_id: String, rule_id: String) -> Result<(), String>`
  - `hosts_copy_config(from_host_id: String, to_host_id: String, kind: String, ids: Option<Vec<String>>) -> Result<serde_json::Value, String>`（支持 `mcp` / `skills` / `prompts` / `plugin_config`，严格剥离密钥不落明文）
  - `federated_list_workspaces()`, `federated_list_flows()`, `federated_list_approvals()`, `federated_list_assistants()`, `federated_list_worktrees()`, `federated_watchdog_health()`（统一返回 `FederatedResult<T> { items: Vec<HostTagged<T>>, host_errors: Vec<HostErrorItem> }`）
  - Tauri Event: `zeroflow://host-event`（payload: `{ host_id, event, payload }`）

- [ ] **Step 1: 重构 `apps/desktop/src-tauri/src/state.rs` 为单窗口 `HostHub` 并先写隔离单元测试**

在 `state.rs` 实现 `HostHub { pub local: Arc<WorkbenchBackend>, pub remote: Arc<HostManager> }` 及 `call_host(&self, host_id: &str, method: &str, params: Value) -> Result<Value, String>`：
- `host_id == "local"` → `dispatch_rpc(&self.local, method, params).await`
- 其他 `host_id` → `self.remote.call(host_id, method, params).await`（**绝不回退 `local`**）

编写单元测试：
```rust
#[tokio::test]
async fn host_hub_never_falls_back_to_local_when_remote_offline() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("local_home");
    let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
    let backend = Arc::new(WorkbenchBackend::boot(data_dir.clone(), builtins).await.unwrap());
    let hub = HostHub::new(Arc::clone(&backend));

    // local 调用正常返回
    let info = hub.call_host("local", "host_info", serde_json::json!({})).await.unwrap();
    assert!(info.get("hostname").is_some());

    // 未连接/不存在远端绝不回退 local
    let err = hub
        .call_host("ssh:offline-box", "list_workspaces", serde_json::json!({}))
        .await
        .unwrap_err();
    assert!(err.contains("未连接") || err.contains("不存在") || err.contains("HOST_OFFLINE"));
    hub.shutdown().await;
}
```

- [ ] **Step 2: 改造 `commands.rs`、`lib.rs`、`single_instance.rs`、`plugin_protocol.rs`、`menu.rs` 并删除旧 `src/remote/`**

关键改动清单：
1. 删除 `apps/desktop/src-tauri/src/remote/` 目录及 `lib.rs` 中的 `pub mod remote;`。
2. `commands.rs`：
   - 既有本地命令（`list_workspaces`、`start_flow` 等）直接访问 `hub.local`（消除每条命令里旧的 `match router.resolve_backend(window.label())` 分支！），保持测试 `desktop_backend_e2e.rs` 与旧调用完全兼容；
   - 移除 `remote_open_window`、`remote_focus_window`、`remote_open_local_window`、`remote_reconnect`、`remote_update_and_retry`、`remote_get_status`；
   - 实现上述全部新 Tauri commands（`host_rpc`、`hosts_*`、`federated_*`）；
   - `federated_*` 内部使用 `futures` / `tokio::task::JoinSet` 并发查询 `local` 与全部处于 `Connected` 状态的远端主机，每台远端超时 4 秒，单机失败写入 `host_errors` 而绝不中断整体返回；
   - `hosts_copy_config` 读取源主机配置（`list_shared_mcps` / `list_shared_skills` / `list_prompt_overrides` / `list_plugins` 非敏感配置）写入目标主机，自动剔除任何 `vault:` 或 secret 字段并在结果返回 `skipped_secrets_notice`。
3. `lib.rs`：
   - 将 `local_backend.subscribe_events()` 与 `hub.remote.subscribe_events()` 统一以 `HostEventEnvelope { host_id, event, payload }` 发射至主窗口 `zeroflow://host-event`（同时对 `local` 保留原有事件名广播兼容未迁完的监听）；
   - 启动参数支持 `--remote-ssh <host>` / `--remote-wsl <distro>` / `--pair <uri>` 时，不再新开窗口，而是启动主窗口后触发对应主机自动连接/配对并通知前端聚焦；
   - 关闭应用时调用 `hub.remote.shutdown_all().await`（仅断开本地附着与隧道，绝不杀远端 `zf daemon`）。
4. `single_instance.rs` 与 `menu.rs`：
   - 二次启动传入远程参数时唤醒主窗口并触发 `HostManager` 连接，移除菜单栏「新建本地窗口 / 独立远端窗口」入口。
5. `plugin_protocol.rs`：
   - `PluginUiEntry` 绑定 `host_id`（默认 `"local"`），通过 `HostHub::call_host(&entry.host_id, "read_plugin_ui_asset", ...)` 加载本机或远端机器上 L2 插件 UI 静态资源，不再依赖多窗口映射。

- [ ] **Step 3: 运行 `zeroflow-desktop` 编译与全部单元测试验证通过**

Run: `cargo test -p zeroflow-desktop --lib && cargo check -p zeroflow-desktop`
Expected: PASS（0 errors, 0 warnings）。

- [ ] **Step 4: 提交 Task 8**

```bash
git add -A apps/desktop/src-tauri/
git commit -m "refactor(desktop): 用单窗口 HostHub 与统一 host_rpc 取代多窗口远程路由"
```

---

### Task 9: `zf-cli` 对齐（`zf host`、`zf pair`、`zf serve --listen`、`zf ctl --host`）与 Daemon 脱离 E2E

**Files:**
- Modify: `crates/zf-cli/Cargo.toml`
- Create: `crates/zf-cli/src/remote_cmd.rs`
- Modify: `crates/zf-cli/src/main.rs`
- Modify: `crates/zf-cli/tests/remote_serve_e2e.rs`

**Interfaces:**
- Consumes: `zf_remote::{HostManager, HostConfigStore, PairingUri}`, `zf_workbench::remote_listener::RemoteAccessConfig`, `zf_workbench::daemon`
- Produces (CLI Subcommands):
  - `zf host list | add-ssh | add-pair | rm | status | logs | restart | stop | update | rollback | ports | forward`
  - `zf pair [--ttl] [--enable] [--allow-public] [--url] | list | revoke <id> | reset-identity`
  - `zf serve --attach | --listen <addr:port> [--allow-public | --refuse-public] [--pairing-address <url>]`
  - `zf ctl ... --host <host_id>`

- [ ] **Step 1: 在 `crates/zf-cli/Cargo.toml` 引入 `zf-remote`，创建 `crates/zf-cli/src/remote_cmd.rs` 并接入 `main.rs`**

实现完整命令分派：
- `zf host ...`：复用 `zf_remote::HostManager` 执行主机列表、添加 SSH/配对、删除、状态探活、尾部日志、重启/停止远端 daemon、原子升级与回滚、端口发现与前台阻塞式端口转发（监听 `Ctrl+C` 清理隧道）。
- `zf pair ...`：通过本地 `DaemonClient`（若本机无 daemon 则操作 `$ZF_HOME` 持久化配置并提示启动）调用 `remote_access_*` RPC 生成/查看/吊销设备及重置身份，支持 `--format json`。
- `zf serve --listen <addr:port>`：在无头服务端模式直接启用 `RemoteListenerController` 并打印监听地址、SPKI 指纹与初始配对链接，阻塞运行直至 `Ctrl+C` / `SIGTERM`。
- `zf ctl --host <host_id>`：当 `--host` 非空且不等于 `"local"` 时，经由 `HostManager::connect` + `call` 路由到对应远端主机执行相同 `ctl` RPC 方法。

- [ ] **Step 2: 扩展 `crates/zf-cli/tests/remote_serve_e2e.rs` 增加 `zf serve --attach` 断开后 daemon 持续存活与二次附着 E2E 测试**

测试验证：
1. 在临时 `ZEROFLOW_HOME` 通过子进程拉起 `zf serve --attach --data-dir <dir>`；
2. 完成 `Ready`（`protocol == 2`）握手后调用 `register_workspace` 注册工作区，并打开一个 PTY 会话写入 `echo PERSIST_OK\n`；
3. 直接关闭子进程 stdin/stdout 管道并终止该 `--attach` 进程（模拟 SSH 断网）；
4. 断言 `zf daemon` 进程仍存活（`probe_status(&data_dir).await.is_some()`）；
5. 拉起第二次 `zf serve --attach --data-dir <dir>`，断言 `list_workspaces` 仍包含刚注册的工作区，且 `pty_open` 复用同一 `session_id` 时 `already_existed == true` 且 `backlog_b64` 解码后包含 `PERSIST_OK`；
6. 最后调用 `daemon_stop` 优雅停机并断言清理干净。

- [ ] **Step 3: 运行 `zf-cli` 全部测试验证通过**

Run: `cargo test -p zf-cli`
Expected: PASS（含新的常驻脱离 E2E 与既有全部测试）。

- [ ] **Step 4: 提交 Task 9**

```bash
git add crates/zf-cli/
git commit -m "feat(cli): 新增 zf host / zf pair / zf serve --listen / zf ctl --host 与常驻脱离 E2E"
```

---

## 阶段 M4：前端多机路由底座、分层设置中心与侧栏多机工作台

### Task 10: 前端多机类型、`api.forHost(hostId)`、`HostStore` 与复合会话键改造

**Files:**
- Modify: `apps/desktop/src/types.ts`
- Modify: `apps/desktop/src/api.ts`
- Create: `apps/desktop/src/stores/hostStore.ts`
- Modify: `apps/desktop/src/components/chat/flowSessionStore.ts`
- Delete: `apps/desktop/src/components/remote/RemoteConnectionOverlay.tsx`

**Interfaces:**
- Consumes: Tauri Commands `host_rpc`, `hosts_*`, `federated_*`, Event `zeroflow://host-event`
- Produces:
  - `apps/desktop/src/types.ts`: `HostId`, `HostKind`, `HostRecord`, `HostConnectionPhase`, `HostStatusSnapshot`, `HostInventory`, `RemoteAccessStatus`, `PairingSession`, `PairedDevice`, `ListeningPort`, `ActiveForward`, `FederatedResult<T>`, `HostTagged<T>`, `HostEventEnvelope`
  - `apps/desktop/src/api.ts`: `api.forHost(hostId: string)`（提供 `hostInfo`, `listWorkspaces`, `registerWorkspace`, `deleteWorkspace`, `listFlows`, `startFlow`, `getFlowDetail`, `submitApproval`, `fsListDir`, `fsReadFile`, `fsSearchFiles`, `ptyOpen`, `ptyWrite`, `ptyResize`, `ptyClose`, `ptyList`, `listRuntimeConfigs`, `scanRuntimes`, `listSharedSkills`, `listSharedMcps`, `listPlugins`, `listBots`, `sendBotMessage` 等完整绑定 `hostId` 的方法）+ `api.hosts.*` + `api.federated.*` + `api.remoteAccess.*`
  - `apps/desktop/src/stores/hostStore.ts`: `useHostStore()`, `refreshHostInventory()`, `connectHost(id)`, `disconnectHost(id)`, `subscribeHostEvent(event, handler)`
  - `apps/desktop/src/components/chat/flowSessionStore.ts`: `makeFlowSessionKey(hostId: string, flowId: string): string`（`hostId === "local"` 时也统一格式 `"local::" + flowId`）

- [ ] **Step 1: 在 `types.ts` 定义完整多机与配对 TypeScript 类型（严格对齐 Rust DTO 字段）**
- [ ] **Step 2: 在 `api.ts` 实现 `hostRpc(hostId, method, params)`、`api.forHost(hostId)`、`api.hosts`、`api.federated`、`api.remoteAccess` 与 `subscribeHostEvent`（同时完善浏览器 mock 预览降级，保证 `http://localhost:1420` 浏览器模式下也能完整预览所有新界面）**
- [ ] **Step 3: 创建 `apps/desktop/src/stores/hostStore.ts`（基于 `useSyncExternalStore`）维护全局主机列表、在线状态、版本升级标记、各主机 `runtimeConfigs` 缓存与活跃端口转发**
- [ ] **Step 4: 升级 `flowSessionStore.ts` 支持复合会话键 `makeFlowSessionKey(hostId, flowId)`，避免多台主机流状态与草稿冲突；删除废弃的 `RemoteConnectionOverlay.tsx`**
- [ ] **Step 5: 运行 TypeScript 类型检查**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 本 Task 修改文件无类型错误（如有暂未迁移的调用点将在 Task 11–13 依次收口，或在此处保持现有调用签名向后兼容确保 `npx tsc --noEmit` 0 errors）。

- [ ] **Step 6: 提交 Task 10**

```bash
git add apps/desktop/src/types.ts apps/desktop/src/api.ts apps/desktop/src/stores/hostStore.ts apps/desktop/src/components/chat/flowSessionStore.ts
git rm apps/desktop/src/components/remote/RemoteConnectionOverlay.tsx
git commit -m "feat(desktop-ui): 建立 HostStore、api.forHost(hostId) 与复合会话键多机底座"
```

---

### Task 11: 「设置 → 远程与主机」双卡片管理中心、页内 `HostScopeBar` 与「从本机复制」

**Files:**
- Create: `apps/desktop/src/components/remote/HostScopeBar.tsx`
- Create: `apps/desktop/src/components/remote/RemoteSettingsPane.tsx`
- Modify: `apps/desktop/src/views/SettingsView.tsx`
- Modify: `apps/desktop/src/views/RuntimesView.tsx`
- Modify: `apps/desktop/src/views/PluginsView.tsx`
- Modify: `apps/desktop/src/components/config/PromptOverridesPane.tsx`
- Modify: `apps/desktop/src/components/config/ChannelSettingsPane.tsx`
- Modify: `apps/desktop/src/styles/layout.css`

**Interfaces:**
- Consumes: `useHostStore`, `api.forHost`, `api.hosts`, `api.remoteAccess`, `apps/desktop/src/components/ui/*`
- Produces:
  - `HostScopeBar({ selectedHostId, onSelectHost, copyConfigKind?, onCopied? })`（仅在存在已添加远端主机时渲染；当选中非 `local` 主机且传入 `copyConfigKind` 时提供「从本机复制到此主机」按钮）
  - `RemoteSettingsPane`（Settings 新增 `"remote"` 一级 Tab，含卡片 1「远程主机管理」与卡片 2「本机远程被控与配对中心」）

- [ ] **Step 1: 实现 `HostScopeBar.tsx`**
  - 遵循 `AGENTS.md` Modern UI 规范：使用 `<SegmentedControl>` 或紧凑胶囊按钮展示「本机」+ 各远端主机（附带状态点，离线主机标灰并支持点击触发重连）；
  - 选中在线远端主机时，按需展示「从本机复制到此主机」按钮（触发 `api.hosts.copyConfig("local", selectedHostId, copyConfigKind)`，成功后 toast 提示并在涉及密钥剥离时展示 `NoticeBanner`）。
- [ ] **Step 2: 实现 `RemoteSettingsPane.tsx`（独立圆角 `<Panel>` 双卡片布局，`8px` 间距）**
  - **卡片 1「远程主机」**：
    - 顶部操作栏：筛选框 + 刷新 + 「添加 SSH 主机」（弹窗表单）+ 「粘贴配对码连接电脑」（输入 `zf://pair?...` 一键完成配对与连接）；
    - 已保存主机列表（`<ListItem bordered>`）：区分 `Server`（SSH）/ `Terminal`（WSL）/ `Monitor`（配对电脑）图标、语义状态点、协议/版本差异柔和徽标（可点击「一键升级」/「回滚」）、一键连接/断开/重连、展开「Daemon 状态与日志抽屉」（展示 `uptime`、`active_flows`、`active_ptys`、尾部日志、重启/停止按钮及运行中任务二次确认弹窗）；
    - 自动发现折叠区：`~/.ssh/config` 主机与 Windows WSL 发行版列表，一键导入并连接。
  - **卡片 2「本机远程被控与配对中心」**：
    - 默认关闭的「允许其他 ZeroFlow 客户端配对连接此电脑」开关；
    - 开启后展示监听端口、访问网段 `<SegmentedControl>`（`仅本机反代` / `局域网与 Tailscale` / `允许公网`，选允许公网时显示 `NoticeBanner tone="warn"`）、自定义反代地址（可选 `wss://...`）；
    - 「生成配对码」按钮：展示 8 位分组短码、`zf://pair?...` 链接一键复制、SPKI 指纹缩写与实时倒计时 `.zf-tabular`；
    - 「已配对设备」列表：显示设备名称、系统架构、在线状态点、最后活跃时间与「吊销」按钮（带确认）。
- [ ] **Step 3: 升级 `SettingsView.tsx` 与子视图（严格按设计分层）**
  - `SettingsSection` 新增 `"remote"`（「远程与主机」），`appearance` 永不切机；
  - `RuntimesView`、`PromptOverridesPane`、`ChannelSettingsPane`、`PluginsView` 接入 `hostId` 与 `HostScopeBar`：
    - `RuntimesView` / `PluginsView` / `ChannelSettingsPane` 按 `selectedHostId` 调用 `api.forHost(selectedHostId)` 读取与修改配置（`ChannelSettingsPane` 对多机同 `app_id` 启用给出冲突 `NoticeBanner`）；
    - `PromptOverridesPane` 与 `PluginsView` 启用 `copyConfigKind="prompts"` / `"plugin_config"` 支持一键从本机复制。
- [ ] **Step 4: 样式全部使用 Design Tokens（零硬编码色值、字号 ≥ 11px、无 `transition: all`）并运行 `npx tsc --noEmit && npm run build`**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
Expected: PASS（0 errors）。

- [ ] **Step 5: 提交 Task 11**

```bash
git add apps/desktop/src/components/remote/HostScopeBar.tsx apps/desktop/src/components/remote/RemoteSettingsPane.tsx apps/desktop/src/views/SettingsView.tsx apps/desktop/src/views/RuntimesView.tsx apps/desktop/src/views/PluginsView.tsx apps/desktop/src/components/config/PromptOverridesPane.tsx apps/desktop/src/components/config/ChannelSettingsPane.tsx apps/desktop/src/styles/layout.css
git commit -m "feat(desktop-ui): 实现设置远程与主机中心、页内 HostScopeBar 与从本机复制同步"
```

---

### Task 12: 单窗口侧栏多机项目树、底部统一主机枢纽、非阻塞连接横幅与会话页端口转发

**Files:**
- Create: `apps/desktop/src/components/remote/HostQuickPopover.tsx`
- Create: `apps/desktop/src/components/remote/HostConnectionBanner.tsx`
- Create: `apps/desktop/src/components/remote/PortsForwardPopover.tsx`
- Modify: `apps/desktop/src/components/remote/RemotePathPickerModal.tsx`
- Modify: `apps/desktop/src/components/remote/RemoteConnectModal.tsx`（简化为快捷添加 SSH / 粘贴配对码弹窗，或按需整合后清理冗余）
- Modify: `apps/desktop/src/components/browser/ContentBrowserPane.tsx`
- Modify: `apps/desktop/src/components/browser/WorkspaceFileTreePane.tsx`
- Modify: `apps/desktop/src/components/browser/WorkspaceFileViewerPane.tsx`
- Modify: `apps/desktop/src/components/browser/WorkspaceTerminalPane.tsx`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`
- Modify: `apps/desktop/src/views/PlainChatView.tsx`
- Modify: `apps/desktop/src/App.tsx`

**Interfaces:**
- Consumes: `useHostStore`, `api.forHost(hostId)`, `makeFlowSessionKey`, `RemotePathPickerModal`
- Produces:
  - 单窗口多机项目分组树（每个会话携带 `{ hostId, workspaceId, flowId }`）
  - 侧栏底部统一「主机与远程」快捷 `<Popover>`（借鉴 Kettu 单入口）
  - 远端会话非阻塞 `HostConnectionBanner` 与 `PortsForwardPopover`（借鉴 Orca Ports）

- [ ] **Step 1: 实现 `HostQuickPopover.tsx`、`HostConnectionBanner.tsx`、`PortsForwardPopover.tsx`**
  - `HostQuickPopover`：侧栏底部单一紧凑按钮（显示在线远端主机计数 `.zf-tabular`），点击展开 `<Popover>` 列出全部主机状态、一键连接/重连、查看活跃端口转发与「管理主机与配对」（跳转 `SettingsView("remote")`）。
  - `HostConnectionBanner`：当正在查看的远端会话对应主机处于 `reconnecting` / `disconnected` / `error` 时，在内容区顶部展示克制横幅（含退避倒计时、一键立即重连、展开最近 50 行连接日志）。
  - `PortsForwardPopover`：在远端会话内容浏览器顶栏显示紧凑「端口」按钮，点击调用 `api.hosts.listPorts(hostId)` 展示自动发现端口 + 已转发规则，支持一键「转发到本地」「浏览器打开 `http://127.0.0.1:<localPort>`」「停止转发」及手动输入端口号转发。
- [ ] **Step 2: 改造 `RemotePathPickerModal`、`ContentBrowserPane`、文件树/查看器/终端 PTY、`FlowDetailView`、`PlainChatView` 支持 `hostId` 参数**
  - 所有文件系统、PTY、会话查询、审批、Diff、工作流操作统一改用 `api.forHost(hostId)`；
  - `WorkspaceTerminalPane` 订阅 `subscribeHostEvent("zeroflow://pty-output", ...)` 时严格校验 `ev.host_id === hostId`；主机重连后自动调用 `ptyOpen` 回放 `backlog_b64` 无损恢复终端显示；
  - 运行时与模型显示名从 `hostStore.runtimeConfigsByHost[hostId]` 经 `runtimeDisplay.ts` 映射，绝不混用本机缓存或裸露原始 ID。
- [ ] **Step 3: 改造 `App.tsx` 移除多窗口与全屏阻塞逻辑，落地多机项目树与统一添加项目弹窗**
  - 选中项目/会话状态升级为 `{ hostId, workspaceId, flowId }`；
  - 未添加远端时侧栏项目区保持现有极简平铺；有远端主机时按主机分块展示可折叠主机头（含状态点与快捷添加项目/重连按钮）；
  - 添加项目弹窗允许选择目标主机（选本机调系统 dialog，选远端唤起 `RemotePathPickerModal(targetHostId)`）。
- [ ] **Step 4: 运行构建验证**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
Expected: PASS（0 errors）。

- [ ] **Step 5: 提交 Task 12**

```bash
git add apps/desktop/src/
git commit -m "feat(desktop-ui): 落地单窗口多机项目树、统一主机枢纽与会话端口转发"
```

---

## 阶段 M5：跨机联邦视图、跨机助手闭环与全量验收

### Task 13: 运行态势、决策收件箱、运维监控、资产集市与编排工坊多机适配

**Files:**
- Modify: `apps/desktop/src/views/ControlTowerView.tsx`
- Modify: `apps/desktop/src/views/ApprovalCenterView.tsx`
- Modify: `apps/desktop/src/views/OpsConsoleView.tsx`
- Modify: `apps/desktop/src/views/MarketView.tsx`
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx`
- Modify: `apps/desktop/src/components/studio/StudioCopilotDock.tsx`（若涉及发布目标主机）

**Interfaces:**
- Consumes: `api.federated.*`, `api.forHost(hostId)`, `api.hosts.copyConfig`, `HostScopeBar`
- Produces:
  - 跨机联邦 Control Tower 与 Approval Center（顶栏 `<Select>` 主机筛选器 + 来源主机徽标 + 单机离线降级提示）
  - 跨机聚合 Ops Watchdog / Worktree（支持对远端 Worktree 执行合并/清理）
  - Market 工作流/智能体一键多机推送 + Skills/MCP 页内 `HostScopeBar` 与「从本机复制到此主机」
  - Studio 保存/发布与试运行目标主机选择器

- [ ] **Step 1: 改造 `ControlTowerView.tsx` 与 `ApprovalCenterView.tsx`**
  - 接入 `api.federated.listFlows()` / `api.federated.listApprovals()`，顶栏提供紧凑主机 `<Select>` 筛选器（`全部主机` / `本机` / 单台远端）；
  - 每条工作流卡片与审批项展示来源主机徽标；审批裁决（通过/驳回/回答提问）与进入详情精准携带 `hostId`；`host_errors` 非空时展示克制的次要降级提示。
- [ ] **Step 2: 改造 `OpsConsoleView.tsx`**
  - 运行健康与 Worktree 默认拉取 `api.federated.watchdogHealth()` / `api.federated.listWorktrees()`，每行带主机徽标，合并/删除 Worktree 调用 `api.forHost(item.hostId)`；工程度量与告警通道支持顶栏主机筛选切换。
- [ ] **Step 3: 改造 `MarketView.tsx` 与 `WorkflowStudioView.tsx`**
  - `MarketView`：工作流与智能体增加「安装/推送到主机」按钮（支持多选在线远端主机同步发布）；Skills 与 MCP 分区嵌入 `HostScopeBar`（`copyConfigKind="skills"` / `"mcp"`）实现 Orca 风格「从本机复制到此主机」。
  - `WorkflowStudioView`：画布编辑保持本机声明式；保存发布与试运行弹窗增加「目标主机」`<Select>`（默认本机，可直接发布并启动到在线远端）。
- [ ] **Step 4: 运行构建验证**

Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
Expected: PASS（0 errors）。

- [ ] **Step 5: 提交 Task 13**

```bash
git add apps/desktop/src/views/
git commit -m "feat(desktop-ui): 落地联邦控制塔/收件箱/运维、集市跨机复制与工坊跨机发布"
```

---

### Task 14: 跨运行时 + 跨机器助手闭环（`BotConfig.remote` + `@主机名` 路由 + 跨机群聊）与全量验收

**Files:**
- Modify: `crates/zf-contracts/src/bot.rs`
- Modify: `crates/zf-bot/src/executor.rs`
- Modify: `crates/zf-bot/src/room.rs`
- Modify: `apps/desktop/src-tauri/src/lib.rs`（将 `HostHub` 的 `RemoteBotInvoker` 实现注入 `local.rooms`）
- Modify: `apps/desktop/src/components/assistants/botChatStore.ts`
- Modify: `apps/desktop/src/components/assistants/AssistantConfigModal.tsx`
- Modify: `apps/desktop/src/views/AssistantsView.tsx`
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`

**Interfaces:**
- Consumes: `api.federated.listAssistants()`, `api.forHost(hostId)`, `useHostStore`, `zf ctl --host`, `HostManager::call`
- Produces:
  - `zf_contracts::bot::BotRemoteConfig { default_target_host: String, allowed_hosts: Vec<String> }`（向后兼容默认 `local`）
  - `zf_bot::room::RemoteBotInvoker` trait（`async fn invoke_remote_bot(&self, host_id: &str, bot_id: &str, scope: &str, prompt: &str) -> Result<String, String>`），由 `HostHub` 注入至 `local.rooms` 支撑跨机协作群聊成员发言
  - 联邦助手列表（复合键 `${hostId}::${botId}`）、1v1 输入框 `@主机名` 提及与目标执行主机路由、跨机协作群聊成员选择与路由

- [ ] **Step 1: 在 `crates/zf-contracts/src/bot.rs` 为 `BotConfig` 增加向后兼容的 `[remote]` 字段并编写 TOML 往返单元测试**

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BotRemoteConfig {
    #[serde(default = "default_local_host")]
    pub default_target_host: String,
    #[serde(default = "default_allowed_hosts")]
    pub allowed_hosts: Vec<String>,
}
fn default_local_host() -> String { "local".into() }
fn default_allowed_hosts() -> Vec<String> { vec!["local".into()] }
impl Default for BotRemoteConfig {
    fn default() -> Self {
        Self {
            default_target_host: default_local_host(),
            allowed_hosts: default_allowed_hosts(),
        }
    }
}
```
在 `crates/zf-contracts/src/bot.rs` 测试确认旧版无 `[remote]` 段的 `bot.toml` 反序列化自动填充 `default_target_host = "local"`、`allowed_hosts = ["local"]`，以及 `is_host_allowed(host_id)` 支持精确匹配与 `"*"` 通配。

- [ ] **Step 2: 扩展 `zf-bot` 执行上下文与跨机指令提示，更新前端 `botChatStore.ts`、`AssistantConfigModal.tsx`、`ChatComposer.tsx`、`AssistantsView.tsx`**
  - `botChatStore.ts`：Bot 维度状态键升级为 `${hostId}::${botId}`，支持联邦汇总本机与所有在线远端机器的 Bot 未读数与流式事件；
  - `AssistantsView.tsx`：左栏统一加载 `api.federated.listAssistants()`（本机与所有在线远端机器的常驻 Bot + 协作群聊，非本机条目显示紧凑主机角标）；
  - 1v1 对话输入框（`ChatComposer`）：存在在线远端主机时，支持输入 `@` 自动补全在线主机名（如 `@prod-gpu`）或底部紧凑选择器指定本轮执行目标主机，将 `target_host_id` 一并透传至后端 Bot 执行器（后端按 `BotConfig.remote.is_host_allowed` 校验权限后注入目标主机上下文与 `zf ctl --host <id>` 能力）；
  - `AssistantConfigModal.tsx`：支持配置 `默认执行主机` 与 `允许调度的主机范围`；
  - 协作群聊创建/编辑：成员列表按主机分组展示全部在线 Bot，允许跨机拉入 Bot 并在消息派发时经 `HostHub` 透明路由。

- [ ] **Step 3: 执行完整工程校验清单（严格对照 `AGENTS.md` 第八章）**

1. **Rust 全量检查与测试（0 errors, 0 warnings）**：
   Run: `cargo check -p zf-contracts -p zf-bot -p zf-remote -p zf-workbench -p zf-cli -p zeroflow-desktop && cargo test -p zf-contracts -p zf-remote -p zf-workbench -p zf-cli`
   Expected: 0 errors, 0 warnings, 全部单元测试与 E2E（含 WSS 配对隧道与 Daemon 脱离 E2E）PASS。
2. **Windows `CREATE_NO_WINDOW` 子进程红线全量自查**：
   Run: `rg --max-columns 300 -n 'Command::new' crates/zf-remote/ crates/zf-workbench/src/ports.rs crates/zf-workbench/src/daemon.rs crates/zf-workbench/src/remote_listener.rs apps/desktop/src-tauri/src/`
   Expected: 非 `#[cfg(test)]` 代码中无裸 `std::process::Command::new`，所有 `tokio::process::Command` 拉起点均有 `#[cfg(windows)]` `CREATE_NO_WINDOW` 或 `configure_isolated_command`。
3. **前端 TypeScript 与生产构建**：
   Run: `cd apps/desktop && npx tsc --noEmit && npm run build`
   Expected: 0 errors。
4. **Modern UI 样式静态检查**：
   Run: `rg --max-columns 300 -n 'transition:\s*all|font-size:\s*(10|9|8)px' apps/desktop/src/styles/ apps/desktop/src/components/remote/`
   Expected: 0 命中。
5. **浏览器实景双模式核查（`http://localhost:1420`）**：
   启动 Vite 开发服务器，在浏览器核查暗色与亮色双模式下的「设置 → 远程与主机」「侧栏主机枢纽」「联邦控制塔/审批」「跨机助手」页面对比度、`8px` 卡片留白、`0px` 顶栏分割线对齐、友好模型/运行时名展示且控制台 0 未捕获错误。

- [ ] **Step 4: 提交 Task 14**

```bash
git add crates/zf-contracts/src/bot.rs crates/zf-bot/ apps/desktop/src/
git commit -m "feat(assistants): 实现跨运行时与跨机器助手路由并完成多机远程重构全量验收"
```

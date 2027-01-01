// ============================================================================
// 多机 SSH / WSL / TLS 1.3 配对与统一联邦调度类型（严格对齐 Rust DTO）
// ============================================================================

import type { DaemonStatusDto, HostInfo, SshConfigHost, WslDistroInfo } from "./types";

/** 本机宿主固定标识（与 zf_remote::model::LOCAL_HOST_ID 对齐）。 */
export const LOCAL_HOST_ID = "local" as const;

/** 当前客户端支持的远程 RPC 协议版本（与 `zf_workbench::protocol::PROTOCOL_VERSION` 对齐）。 */
export const LOCAL_PROTOCOL_VERSION = 2 as const;

/** 主机唯一标识（如 `local`、`ssh:prod-dev`、`wsl:Ubuntu-24.04`、`pair:<instance_id>`）。 */
export type HostId = string;

/** 主机接入类型（与 zf_remote::model::HostKind 对齐）。 */
export type HostKind = "local" | "ssh" | "wsl" | "paired";

/** 端口转发规则（持久化于 HostRecord.port_forwards）。 */
export interface PortForwardRule {
  id: string;
  remote_port: number;
  local_port: number;
  label?: string | null;
  auto_restore: boolean;
  created_at?: string | null;
}

/** 活跃端口转发通道运行状态（与 zf_remote::model::PortForwardStatus 对齐）。 */
export type PortForwardStatus = "pending" | "active" | "reconnecting" | "stopped" | "error";

/** 端口转发底层承载通道类型（与 zf_remote::tunnel::TunnelVia 对齐）。 */
export type TunnelVia = "ssh_control_master" | "ssh_process" | "wss";

/** 活跃端口转发视图（与 zf_remote::tunnel::ActiveForwardDto 对齐）。 */
export interface ActiveForward {
  rule_id: string;
  host_id: HostId;
  remote_host: string;
  remote_port: number;
  local_port: number;
  status: PortForwardStatus;
  error?: string | null;
  auto_restore: boolean;
  via: TunnelVia;
}

/** 统一持久化于 ~/.zeroflow/hosts.json 的主机记录（严禁保存明文设备令牌）。 */
export interface HostRecord {
  id: HostId;
  kind: HostKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  pair_instance_id?: string | null;
  pair_spki_sha256?: string | null;
  pair_device_id?: string | null;
  pair_addrs: string[];
  pair_url?: string | null;
  last_reachable_addr?: string | null;
  credential_ref?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
  port_forwards: PortForwardRule[];
  last_connected_at?: string | null;
  created_at: string;
  updated_at: string;
}

/** 保存或更新 SSH / WSL 主机配置时的入参（与 zf_remote::model::HostConfigInput 对齐）。 */
export interface HostConfigInput {
  id?: string | null;
  kind: HostKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args?: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
  /** 为 undefined/null 时保留既有端口转发规则，为数组时整体替换。 */
  port_forwards?: PortForwardRule[] | null;
}

/** 远程主机连接状态机阶段（与 zf_remote::model::HostConnectionPhase 对齐）。 */
export type HostConnectionPhase =
  | "disconnected"
  | "connecting"
  | "probing"
  | "deploying"
  | "attaching"
  | "connected"
  | "reconnecting"
  | "error";

/** 单台主机的实时连接状态快照（与 zf_remote::model::HostStatusSnapshot 对齐）。 */
export interface HostStatusSnapshot {
  host_id: HostId;
  phase: HostConnectionPhase;
  message: string;
  error_code?: string | null;
  recoverable: boolean;
  attempt: number;
  next_retry_ms?: number | null;
  detected_os?: string | null;
  detected_arch?: string | null;
  checked_paths: string[];
  expected_local_binary_path?: string | null;
  remote_binary_used?: string | null;
  remote_has_cargo: boolean;
  remote_has_curl: boolean;
  can_auto_install_rust: boolean;
  upgrade_available: boolean;
  remote_protocol?: number | null;
  remote_version?: string | null;
  host_info?: HostInfo | null;
  daemon_status?: DaemonStatusDto | null;
  logs: string[];
  updated_at?: string | null;
}

/** 主机管理面板所需的完整主机清单与发现结果（与 zf_remote::model::HostInventoryDto 对齐）。 */
export interface HostInventory {
  hosts: HostRecord[];
  statuses: HostStatusSnapshot[];
  ssh_config_hosts: SshConfigHost[];
  wsl_distros: WslDistroInfo[];
  wsl_supported: boolean;
  local_remote_bins_dir: string;
}

/** 守护进程运维动作。 */
export type DaemonAction = "status" | "logs" | "restart" | "stop";

/** 守护进程日志尾部快照（与 zf_workbench::daemon::DaemonLogsDto 对齐）。 */
export interface DaemonLogsDto {
  log_path: string;
  lines: string[];
  truncated: boolean;
}

/** 允许接入被控端 WSS 监听器的来源网段策略（与 zf_workbench::remote_listener::AccessScope 对齐）。 */
export type AccessScope = "loopback_only" | "private_and_tailscale" | "allow_public";

/** 被控端远程访问增量配置入参（与 RemoteAccessConfigureInput 对齐，严禁附加未知字段）。 */
export interface RemoteAccessConfigureInput {
  enabled?: boolean;
  bind_addr?: string;
  port?: number;
  access_scope?: AccessScope;
  advertised_url?: string | null;
  host_name?: string;
}

/** 被控端远程访问监听状态快照（与 RemoteAccessStatusDto 对齐）。 */
export interface RemoteAccessStatus {
  enabled: boolean;
  listening: boolean;
  bind_addr: string;
  port: number;
  active_port?: number | null;
  access_scope: AccessScope;
  advertised_url?: string | null;
  host_name: string;
  instance_id: string;
  spki_sha256?: string | null;
  addresses: string[];
  paired_device_count: number;
  online_device_count: number;
  active_pairing_expires_at?: string | null;
  last_error?: string | null;
}

/** 一次性配对会话视图（与 PairingSessionDto 对齐）。 */
export interface PairingSession {
  uri: string;
  short_code: string;
  spki_sha256: string;
  expires_at: string;
  addresses: string[];
}

/** 已配对控制端设备视图（与 PairedDeviceDto 对齐）。 */
export interface PairedDevice {
  device_id: string;
  device_name: string;
  client_os: string;
  client_arch: string;
  paired_at: string;
  last_seen_at?: string | null;
  online: boolean;
  revoked_at?: string | null;
}

/** 活跃监听 TCP 端口描述（与 zf_workbench::ports::ListeningPortDto 对齐）。 */
export interface ListeningPort {
  port: number;
  bind_addr: string;
  pid?: number | null;
  process_name?: string | null;
  command_preview?: string | null;
  cwd?: string | null;
  workspace_id?: string | null;
  protocol_hint: string;
}

/** 后端登记的 PTY 终端会话摘要（与 zf_workbench::terminal::PtySessionSummaryDto 对齐）。 */
export interface PtySessionSummary {
  session_id: string;
  cwd: string;
  shell: string;
  alive: boolean;
}

/** 联邦跨机聚合条目包装（与 commands::HostTagged<T> 对齐）。 */
export interface HostTagged<T> {
  host_id: HostId;
  item: T;
}

/** 联邦跨机聚合单机失败项（与 commands::HostErrorItem 对齐）。 */
export interface HostErrorItem {
  host_id: HostId;
  error: string;
}

/** 联邦跨机聚合统一返回结构（与 commands::FederatedResult<T> 对齐）。 */
export interface FederatedResult<T> {
  items: HostTagged<T>[];
  host_errors: HostErrorItem[];
}

/** 跨主机统一事件信封（与 zf_remote::manager::HostEventEnvelope 对齐）。 */
export interface HostEventEnvelope<TPayload = unknown> {
  host_id: HostId;
  event: string;
  payload: TPayload;
}

/** 主机连接状态变更事件载体（与 HostStatusEvent 平铺结构对齐）。 */
export type HostStatusEvent = HostStatusSnapshot;

/** 跨机配置复制类型。 */
export type CopyConfigKind = "mcp" | "skills" | "prompts" | "plugin_config";

/** 跨机配置复制结果（与 commands::copy_host_config_inner 返回对齐）。 */
export interface CopyConfigResult {
  ok: boolean;
  from_host_id: HostId;
  to_host_id: HostId;
  kind: CopyConfigKind | string;
  copied_count: number;
  copied_ids: string[];
  skipped_secret_fields: string[];
  skipped_items: string[];
  errors: string[];
  skipped_secrets_notice: string;
}

/** 远端 `zf` 原子升级返回结果。 */
export interface RemoteUpgradeResult {
  ok: boolean;
  host_id: HostId;
  deployed_path: string;
  remote_version?: string | null;
  remote_protocol?: number | null;
  daemon_status?: DaemonStatusDto | null;
  rolled_back: boolean;
}

/** 远端 `zf` 原子回滚返回结果。 */
export interface RemoteRollbackResult {
  ok: boolean;
  host_id: HostId;
  restored_path: string;
  remote_version?: string | null;
  remote_protocol?: number | null;
  daemon_status?: DaemonStatusDto | null;
}

/** 远程连接与配对常见结构化错误码哨兵。 */
export const HOST_ERROR_CODES = {
  HOST_OFFLINE: "HOST_OFFLINE",
  PROTOCOL_MISMATCH: "PROTOCOL_MISMATCH",
  SERVER_BINARY_MISSING: "SERVER_BINARY_MISSING",
  DEPLOY_FAILED: "DEPLOY_FAILED",
  BOOTSTRAP_FAILED: "BOOTSTRAP_FAILED",
  CONFIRM_ACTIVE_FLOWS: "CONFIRM_ACTIVE_FLOWS",
  UNREACHABLE: "UNREACHABLE",
  HANDSHAKE_TIMEOUT: "HANDSHAKE_TIMEOUT",
  HANDSHAKE_FAILED: "HANDSHAKE_FAILED",
  HEARTBEAT_TIMEOUT: "HEARTBEAT_TIMEOUT",
  CONNECTION_CLOSED: "CONNECTION_CLOSED",
  SPKI_MISMATCH: "SPKI_MISMATCH",
  TOKEN_REVOKED: "TOKEN_REVOKED",
  AUTH_FAILED: "AUTH_FAILED",
  INSTANCE_MISMATCH: "INSTANCE_MISMATCH",
  PORT_FORWARD_DENIED: "PORT_FORWARD_DENIED",
} as const;

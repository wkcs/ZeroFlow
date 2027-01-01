/**
 * 浏览器预览模式多机远程连接、端口转发、被控端配对与联邦聚合内存模拟后端。
 *
 * 设计约束：
 * - 严格模拟 Rust `HostManager` 的隔离语义：离线或未知远端 `hostId` 必须抛出 `HOST_OFFLINE`，绝不静默回退 `"local"`；
 * - 状态变更会派发 `CustomEvent("zf:mock-event")`，驱动 `HostStore` 与桌面端预览 UI 实时响应；
 * - 预置 1 台已连接 SSH 主机（`ssh:prod-dev`，带可升级标记）与 1 台已连接配对主机（`pair:gpu-lab-01`）。
 */
import {
  HOST_ERROR_CODES,
  LOCAL_HOST_ID,
  type AccessScope,
  type ActiveForward,
  type CopyConfigKind,
  type CopyConfigResult,
  type DaemonAction,
  type DaemonLogsDto,
  type DaemonStatusDto,
  type FederatedResult,
  type HostConfigInput,
  type HostEventEnvelope,
  type HostId,
  type HostInfo,
  type HostInventory,
  type HostRecord,
  type HostStatusSnapshot,
  type ListeningPort,
  type PairedDevice,
  type PairingSession,
  type PortForwardRule,
  type PtySessionSummary,
  type RemoteAccessConfigureInput,
  type RemoteAccessStatus,
  type RemoteProbeResult,
  type RemoteRollbackResult,
  type RemoteUpgradeResult,
  type RuntimeView,
  type WorkspaceRecord,
  type FlowOverview,
  type ApprovalRecord,
  type BotSummaryRecord,
  type WorktreeInfo,
  type WatchdogHealthItem,
} from "../types";

const nowIso = () => new Date().toISOString();

/** 向浏览器预览环境派发统一 `zeroflow://host-event` 模拟事件。 */
function emitMockHostEvent<T>(envelope: HostEventEnvelope<T>): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(
    new CustomEvent("zf:mock-event", {
      detail: {
        event: "zeroflow://host-event",
        payload: envelope,
      },
    })
  );
}

/** 从随机字节生成 64 位十六进制 mock SPKI 指纹（仅用于浏览器预览）。 */
function makeMockFingerprint(seed: string): string {
  let out = "";
  for (let i = 0; i < 64; i += 1) {
    const ch = seed.charCodeAt(i % seed.length);
    out += ((ch * 31 + i * 17) & 0x0f).toString(16);
  }
  return out;
}

const INITIAL_TIME = "2027-01-01T07:00:00.000Z";

interface MockRemoteFixture {
  hostInfo: HostInfo;
  workspaces: WorkspaceRecord[];
  runtimes: RuntimeView[];
  ports: ListeningPort[];
  ptys: PtySessionSummary[];
  daemonStatus: DaemonStatusDto;
  daemonLogs: string[];
  remoteAccess: RemoteAccessStatus;
  devices: PairedDevice[];
}

function makeMockHostInfo(
  hostname: string,
  username: string,
  os: string,
  arch: string,
  version: string
): HostInfo {
  const home = os === "macos" ? `/Users/${username}` : `/home/${username}`;
  return {
    hostname,
    username,
    os,
    arch,
    home_dir: home,
    zeroflow_home: `${home}/.zeroflow`,
    zf_version: version,
    path_sep: "/",
  };
}

function makeMockRuntime(
  id: string,
  displayName: string,
  modelId: string,
  modelDisplayName: string
): RuntimeView {
  return {
    runtime_id: id,
    display_name: displayName,
    adapter_id: id,
    enabled: true,
    status: "ready",
    binary_path: `/usr/local/bin/${id}`,
    default_model: modelId,
    default_reasoning_effort: "medium",
    env: {},
    extra_args: [],
    last_scanned_at: nowIso(),
    scan: {
      id,
      display_name: displayName,
      cli_version: "1.4.2",
      binary_path: `/usr/local/bin/${id}`,
      online: true,
      authenticated: true,
      account_label: "dev@example.com",
      status_message: "已就绪",
      capabilities: {
        transport: "native-stream",
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort: true,
        supports_compact: true,
        skill_delivery: "native-roots",
        instructions_each_start: false,
        hooks: {
          pre_tool_use: true,
          post_tool_use: true,
          session_start: true,
          pre_compact: false,
        },
      },
      models: [
        {
          id: modelId,
          display_name: modelDisplayName,
          context_window: 200000,
          description: "默认主力模型",
          is_default: true,
          default_reasoning_effort: "medium",
          supported_reasoning_efforts: ["low", "medium", "high"],
        },
      ],
      slash_commands: [],
    },
  };
}

const mockHosts: HostRecord[] = [
  {
    id: "ssh:prod-dev",
    kind: "ssh",
    name: "prod-dev",
    ssh_host: "10.0.0.42",
    ssh_user: "ubuntu",
    ssh_port: 22,
    ssh_identity_file: "~/.ssh/id_ed25519",
    ssh_proxy_jump: null,
    ssh_extra_args: [],
    wsl_distro: null,
    wsl_user: null,
    pair_instance_id: null,
    pair_spki_sha256: null,
    pair_device_id: null,
    pair_addrs: [],
    pair_url: null,
    last_reachable_addr: null,
    credential_ref: null,
    remote_binary_path: "/home/ubuntu/.zeroflow-server/bin/zf",
    local_server_binary: null,
    remote_data_dir: "/home/ubuntu/.zeroflow",
    default_workspace_path: "/home/ubuntu/workspace/api-server",
    bootstrap_command: null,
    port_forwards: [
      {
        id: "pf-ssh-5173",
        remote_port: 5173,
        local_port: 15173,
        label: "Vite 预览服务",
        auto_restore: true,
        created_at: INITIAL_TIME,
      },
    ],
    last_connected_at: nowIso(),
    created_at: INITIAL_TIME,
    updated_at: nowIso(),
  },
  {
    id: "pair:gpu-lab-01",
    kind: "paired",
    name: "GPU 算力节点 01",
    ssh_host: null,
    ssh_user: null,
    ssh_port: null,
    ssh_identity_file: null,
    ssh_proxy_jump: null,
    ssh_extra_args: [],
    wsl_distro: null,
    wsl_user: null,
    pair_instance_id: "gpu-lab-01",
    pair_spki_sha256: makeMockFingerprint("gpu-lab-01"),
    pair_device_id: "dev-macbook-nick",
    pair_addrs: ["100.64.0.18:17860", "192.168.10.18:17860"],
    pair_url: null,
    last_reachable_addr: "100.64.0.18:17860",
    credential_ref: "vault:remote:pair:pair:gpu-lab-01:token",
    remote_binary_path: null,
    local_server_binary: null,
    remote_data_dir: null,
    default_workspace_path: "/data/projects/inference",
    bootstrap_command: null,
    port_forwards: [],
    last_connected_at: nowIso(),
    created_at: INITIAL_TIME,
    updated_at: nowIso(),
  },
];

const mockStatuses = new Map<HostId, HostStatusSnapshot>([
  [
    "ssh:prod-dev",
    {
      host_id: "ssh:prod-dev",
      phase: "connected",
      message: "SSH 通道已就绪（发现可升级版本）",
      error_code: null,
      recoverable: true,
      attempt: 0,
      next_retry_ms: null,
      detected_os: "linux",
      detected_arch: "x86_64",
      checked_paths: ["/home/ubuntu/.zeroflow-server/bin/zf"],
      expected_local_binary_path: "~/.zeroflow/remote-bins/zf-linux-x86_64",
      remote_binary_used: "/home/ubuntu/.zeroflow-server/bin/zf",
      remote_has_cargo: true,
      remote_has_curl: true,
      can_auto_install_rust: false,
      upgrade_available: true,
      remote_protocol: 2,
      remote_version: "0.1.0-rc.1",
      host_info: makeMockHostInfo("prod-dev", "ubuntu", "linux", "x86_64", "0.1.0-rc.1"),
      daemon_status: {
        running: true,
        pid: 18422,
        protocol: 2,
        version: "0.1.0-rc.1",
        data_dir: "/home/ubuntu/.zeroflow",
        endpoint: "/home/ubuntu/.zeroflow/daemon.sock",
        started_at: INITIAL_TIME,
        connected_clients: 1,
        bot_count: 1,
        enabled_bot_count: 1,
        os: "linux",
        arch: "x86_64",
        uptime_secs: 4820,
        active_flows: 1,
        active_ptys: 1,
        binary_path: "/home/ubuntu/.zeroflow-server/bin/zf",
        has_prev_backup: true,
      },
      logs: [
        "[SSH] 已连接 ubuntu@10.0.0.42:22",
        "[Probe] 检测到 linux/x86_64，zf 0.1.0-rc.1（protocol=2）",
        "[Attach] 已附着远端 zf daemon",
      ],
      updated_at: nowIso(),
    },
  ],
  [
    "pair:gpu-lab-01",
    {
      host_id: "pair:gpu-lab-01",
      phase: "connected",
      message: "TLS 1.3 配对通道已连接",
      error_code: null,
      recoverable: true,
      attempt: 0,
      next_retry_ms: null,
      detected_os: "linux",
      detected_arch: "x86_64",
      checked_paths: [],
      expected_local_binary_path: null,
      remote_binary_used: null,
      remote_has_cargo: false,
      remote_has_curl: false,
      can_auto_install_rust: false,
      upgrade_available: false,
      remote_protocol: 2,
      remote_version: "0.1.0",
      host_info: makeMockHostInfo("gpu-lab-01", "ml", "linux", "x86_64", "0.1.0"),
      daemon_status: {
        running: true,
        pid: 4096,
        protocol: 2,
        version: "0.1.0",
        data_dir: "/home/ml/.zeroflow",
        endpoint: "/home/ml/.zeroflow/daemon.sock",
        started_at: INITIAL_TIME,
        connected_clients: 2,
        bot_count: 1,
        enabled_bot_count: 1,
        os: "linux",
        arch: "x86_64",
        uptime_secs: 14600,
        active_flows: 0,
        active_ptys: 0,
        binary_path: "/usr/local/bin/zf",
        has_prev_backup: false,
      },
      logs: [
        "[WSS] 正在连接 100.64.0.18:17860",
        "[TLS] SPKI 指纹校验通过",
        "[WSS] 配对会话已就绪",
      ],
      updated_at: nowIso(),
    },
  ],
]);

let mockActiveForwards: ActiveForward[] = [
  {
    rule_id: "pf-ssh-5173",
    host_id: "ssh:prod-dev",
    remote_host: "127.0.0.1",
    remote_port: 5173,
    local_port: 15173,
    status: "active",
    error: null,
    auto_restore: true,
    via: "ssh_control_master",
  },
];

let localRemoteAccess: RemoteAccessStatus = {
  enabled: false,
  listening: false,
  bind_addr: "0.0.0.0",
  port: 17860,
  active_port: null,
  access_scope: "private_and_tailscale",
  advertised_url: null,
  host_name: "preview-host",
  instance_id: "local-preview-01",
  spki_sha256: makeMockFingerprint("local-preview-01"),
  addresses: ["100.64.0.9:17860", "192.168.1.25:17860"],
  paired_device_count: 1,
  online_device_count: 0,
  active_pairing_expires_at: null,
  last_error: null,
};

let localPairedDevices: PairedDevice[] = [
  {
    device_id: "dev-office-studio",
    device_name: "Office Studio Mac",
    client_os: "macos",
    client_arch: "aarch64",
    paired_at: INITIAL_TIME,
    last_seen_at: nowIso(),
    online: false,
    revoked_at: null,
  },
];

const remoteFixtures: Record<HostId, MockRemoteFixture> = {
  "ssh:prod-dev": {
    hostInfo: makeMockHostInfo("prod-dev", "ubuntu", "linux", "x86_64", "0.1.0-rc.1"),
    workspaces: [
      {
        id: "ws-prod-api",
        name: "api-server",
        root_path: "/home/ubuntu/workspace/api-server",
        default_runtime: "codex",
        default_model: "gpt-5-codex",
        default_reasoning_effort: "medium",
        max_concurrency: 2,
        skills: [],
        mcps: [],
        hooks: [],
        cli_tools: ["git", "cargo"],
        env: {},
        created_at: INITIAL_TIME,
      },
    ],
    runtimes: [
      makeMockRuntime("codex", "Codex CLI", "gpt-5-codex", "GPT-5 Codex"),
      makeMockRuntime("claude-code", "Claude Code", "claude-sonnet-4-5", "Claude Sonnet 4.5"),
    ],
    ports: [
      {
        port: 5173,
        bind_addr: "127.0.0.1",
        pid: 22104,
        process_name: "node",
        command_preview: "vite --host 127.0.0.1 --port 5173",
        cwd: "/home/ubuntu/workspace/api-server/web",
        workspace_id: "ws-prod-api",
        protocol_hint: "http",
      },
      {
        port: 8080,
        bind_addr: "127.0.0.1",
        pid: 19301,
        process_name: "api-server",
        command_preview: "./target/release/api-server --listen 127.0.0.1:8080",
        cwd: "/home/ubuntu/workspace/api-server",
        workspace_id: "ws-prod-api",
        protocol_hint: "http",
      },
      {
        port: 5432,
        bind_addr: "127.0.0.1",
        pid: 1204,
        process_name: "postgres",
        command_preview: "/usr/lib/postgresql/16/bin/postgres",
        cwd: null,
        workspace_id: null,
        protocol_hint: "tcp",
      },
    ],
    ptys: [
      {
        session_id: "pty-prod-main",
        cwd: "/home/ubuntu/workspace/api-server",
        shell: "bash",
        alive: true,
      },
    ],
    daemonStatus: mockStatuses.get("ssh:prod-dev")!.daemon_status!,
    daemonLogs: [
      "[2027-01-01T07:00:01Z] zf-daemon started on linux/x86_64 pid=18422",
      "[2027-01-01T07:05:12Z] attached client via ssh stdio",
      "[2027-01-01T07:12:44Z] flow api-release-check active (1 running node)",
    ],
    remoteAccess: {
      ...localRemoteAccess,
      host_name: "prod-dev",
      instance_id: "prod-dev-01",
      spki_sha256: makeMockFingerprint("prod-dev-01"),
      addresses: ["10.0.0.42:17860"],
      paired_device_count: 0,
    },
    devices: [],
  },
  "pair:gpu-lab-01": {
    hostInfo: makeMockHostInfo("gpu-lab-01", "ml", "linux", "x86_64", "0.1.0"),
    workspaces: [
      {
        id: "ws-gpu-infer",
        name: "inference",
        root_path: "/data/projects/inference",
        default_runtime: "claude-code",
        default_model: "claude-sonnet-4-5",
        default_reasoning_effort: "high",
        max_concurrency: 1,
        skills: [],
        mcps: [],
        hooks: [],
        cli_tools: ["python3", "nvidia-smi"],
        env: {},
        created_at: INITIAL_TIME,
      },
    ],
    runtimes: [
      makeMockRuntime("claude-code", "Claude Code", "claude-sonnet-4-5", "Claude Sonnet 4.5"),
    ],
    ports: [
      {
        port: 8000,
        bind_addr: "127.0.0.1",
        pid: 8821,
        process_name: "python3",
        command_preview: "uvicorn serve:app --port 8000",
        cwd: "/data/projects/inference",
        workspace_id: "ws-gpu-infer",
        protocol_hint: "http",
      },
    ],
    ptys: [],
    daemonStatus: mockStatuses.get("pair:gpu-lab-01")!.daemon_status!,
    daemonLogs: [
      "[2027-01-01T06:40:00Z] zf-daemon started on linux/x86_64 pid=4096",
      "[2027-01-01T06:40:02Z] TLS 1.3 WSS listener bound on 0.0.0.0:17860",
      "[2027-01-01T07:02:18Z] paired device dev-macbook-nick connected",
    ],
    remoteAccess: {
      ...localRemoteAccess,
      enabled: true,
      listening: true,
      active_port: 17860,
      host_name: "gpu-lab-01",
      instance_id: "gpu-lab-01",
      spki_sha256: makeMockFingerprint("gpu-lab-01"),
      addresses: ["100.64.0.18:17860", "192.168.10.18:17860"],
      paired_device_count: 1,
      online_device_count: 1,
    },
    devices: [
      {
        device_id: "dev-macbook-nick",
        device_name: "MacBook Pro",
        client_os: "macos",
        client_arch: "aarch64",
        paired_at: INITIAL_TIME,
        last_seen_at: nowIso(),
        online: true,
        revoked_at: null,
      },
    ],
  },
};

function disconnectedSnapshot(hostId: HostId): HostStatusSnapshot {
  return {
    host_id: hostId,
    phase: "disconnected",
    message: "未连接",
    error_code: null,
    recoverable: true,
    attempt: 0,
    next_retry_ms: null,
    detected_os: null,
    detected_arch: null,
    checked_paths: [],
    expected_local_binary_path: null,
    remote_binary_used: null,
    remote_has_cargo: false,
    remote_has_curl: false,
    can_auto_install_rust: false,
    upgrade_available: false,
    remote_protocol: null,
    remote_version: null,
    host_info: null,
    daemon_status: null,
    logs: [],
    updated_at: nowIso(),
  };
}

function getOrCreateFixture(host: HostRecord): MockRemoteFixture {
  const existing = remoteFixtures[host.id];
  if (existing) return existing;
  const created: MockRemoteFixture = {
    hostInfo: makeMockHostInfo(
      host.name,
      host.ssh_user ?? host.wsl_user ?? "developer",
      "linux",
      "x86_64",
      "0.1.0"
    ),
    workspaces: [],
    runtimes: [makeMockRuntime("codex", "Codex CLI", "gpt-5-codex", "GPT-5 Codex")],
    ports: [],
    ptys: [],
    daemonStatus: {
      running: true,
      pid: 9001,
      protocol: 2,
      version: "0.1.0",
      data_dir: host.remote_data_dir ?? "/home/developer/.zeroflow",
      endpoint: `${host.remote_data_dir ?? "/home/developer/.zeroflow"}/daemon.sock`,
      started_at: nowIso(),
      connected_clients: 1,
      bot_count: 0,
      enabled_bot_count: 0,
      os: "linux",
      arch: "x86_64",
      uptime_secs: 60,
      active_flows: 0,
      active_ptys: 0,
      has_prev_backup: false,
    },
    daemonLogs: [`[${nowIso()}] zf-daemon ready (${host.name})`],
    remoteAccess: {
      ...localRemoteAccess,
      host_name: host.name,
      instance_id: host.id,
      spki_sha256: makeMockFingerprint(host.id),
      addresses: [],
      paired_device_count: 0,
    },
    devices: [],
  };
  remoteFixtures[host.id] = created;
  return created;
}

function assertConnectedRemote(hostId: HostId): { host: HostRecord; fixture: MockRemoteFixture } {
  const host = mockHosts.find((h) => h.id === hostId);
  if (!host) {
    throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 未找到远程主机 \`${hostId}\``);
  }
  const status = mockStatuses.get(hostId);
  if (!status || status.phase !== "connected") {
    throw new Error(
      `${HOST_ERROR_CODES.HOST_OFFLINE}: 远程主机 \`${host.name}\` 当前未连接（${status?.phase ?? "disconnected"}）`
    );
  }
  return { host, fixture: getOrCreateFixture(host) };
}

function broadcastStatus(snapshot: HostStatusSnapshot): void {
  mockStatuses.set(snapshot.host_id, snapshot);
  emitMockHostEvent({
    host_id: snapshot.host_id,
    event: "zeroflow://host-status",
    payload: snapshot,
  });
}

function broadcastForwards(hostId: HostId): void {
  const list = mockActiveForwards.filter((f) => f.host_id === hostId);
  emitMockHostEvent({
    host_id: hostId,
    event: "zeroflow://port-forwards-updated",
    payload: list,
  });
}

function handleLocalRemoteAccessRpc(
  method: string,
  params: Record<string, unknown>
): unknown | undefined {
  switch (method) {
    case "remote_access_status":
      return { ...localRemoteAccess };
    case "remote_access_configure": {
      const input = params as RemoteAccessConfigureInput;
      const nextEnabled = input.enabled ?? localRemoteAccess.enabled;
      const nextPort = input.port ?? localRemoteAccess.port;
      localRemoteAccess = {
        ...localRemoteAccess,
        enabled: nextEnabled,
        listening: nextEnabled,
        bind_addr: input.bind_addr ?? localRemoteAccess.bind_addr,
        port: nextPort,
        active_port: nextEnabled ? (nextPort === 0 ? 17860 : nextPort) : null,
        access_scope: (input.access_scope ?? localRemoteAccess.access_scope) as AccessScope,
        advertised_url:
          input.advertised_url !== undefined
            ? input.advertised_url
            : localRemoteAccess.advertised_url,
        host_name: input.host_name ?? localRemoteAccess.host_name,
        last_error: null,
      };
      return { ...localRemoteAccess };
    }
    case "remote_access_create_pairing": {
      const ttl = typeof params.ttl_secs === "number" ? params.ttl_secs : 600;
      const expiresAt = new Date(Date.now() + ttl * 1000).toISOString();
      const shortCode = "ZF-4829-K7P2";
      localRemoteAccess = {
        ...localRemoteAccess,
        active_pairing_expires_at: expiresAt,
      };
      const fp = localRemoteAccess.spki_sha256 ?? makeMockFingerprint("local");
      const session: PairingSession = {
        uri: `zf://pair?v=1&id=${encodeURIComponent(localRemoteAccess.instance_id)}&name=${encodeURIComponent(localRemoteAccess.host_name)}&fp=${fp}&code=${shortCode}&addrs=${localRemoteAccess.addresses.join(",")}`,
        short_code: shortCode,
        spki_sha256: fp,
        expires_at: expiresAt,
        addresses: [...localRemoteAccess.addresses],
      };
      return session;
    }
    case "remote_access_list_devices":
      return localPairedDevices.map((d) => ({ ...d }));
    case "remote_access_revoke_device": {
      const deviceId = String(params.device_id ?? "").trim();
      const target = localPairedDevices.find((d) => d.device_id === deviceId);
      if (!target) {
        throw new Error(`未找到已配对设备 \`${deviceId}\``);
      }
      target.revoked_at = nowIso();
      target.online = false;
      localRemoteAccess = {
        ...localRemoteAccess,
        paired_device_count: localPairedDevices.filter((d) => !d.revoked_at).length,
        online_device_count: localPairedDevices.filter((d) => d.online && !d.revoked_at).length,
      };
      return { ...target };
    }
    case "remote_access_reset_identity": {
      localPairedDevices = [];
      const newFp = makeMockFingerprint(`reset-${Date.now()}`);
      localRemoteAccess = {
        ...localRemoteAccess,
        spki_sha256: newFp,
        paired_device_count: 0,
        online_device_count: 0,
        active_pairing_expires_at: null,
      };
      return { ...localRemoteAccess };
    }
    default:
      return undefined;
  }
}

function handleRemoteRpc(
  hostId: HostId,
  method: string,
  params: Record<string, unknown>
): unknown {
  const { host, fixture } = assertConnectedRemote(hostId);
  switch (method) {
    case "host_info":
      return { ...fixture.hostInfo };
    case "list_workspaces":
      return fixture.workspaces.map((w) => ({ ...w }));
    case "register_workspace": {
      const ws: WorkspaceRecord = {
        id: `ws-${Date.now()}`,
        name: String(params.name ?? "remote-project"),
        root_path: String(params.root_path ?? "/home/developer/project"),
        default_runtime: "codex",
        default_model: null,
        default_reasoning_effort: null,
        max_concurrency: 1,
        skills: [],
        mcps: [],
        hooks: [],
        cli_tools: [],
        env: {},
        created_at: nowIso(),
      };
      fixture.workspaces.push(ws);
      return { ...ws };
    }
    case "delete_workspace": {
      const wsId = String(params.workspace_id ?? "");
      fixture.workspaces = fixture.workspaces.filter((w) => w.id !== wsId);
      return null;
    }
    case "list_flows":
    case "list_all_flows_overview":
    case "list_approvals":
    case "list_shared_skills":
    case "list_shared_mcps":
    case "list_plugins":
    case "bot_list":
    case "room_list":
    case "list_workspace_worktrees":
    case "list_watchdog_health":
      return [];
    case "list_runtime_configs":
      return fixture.runtimes.map((r) => ({ ...r }));
    case "scan_local_runtimes":
      return fixture.runtimes.map((r) => ({ ...r, last_scanned_at: nowIso() }));
    case "scan_runtime": {
      const rtId = String(params.runtime_id ?? "");
      const found = fixture.runtimes.find((r) => r.runtime_id === rtId);
      if (!found) throw new Error(`未找到运行时 \`${rtId}\``);
      found.last_scanned_at = nowIso();
      return { ...found };
    }
    case "save_runtime_config": {
      const input = params.input as Partial<RuntimeView> & { runtime_id?: string };
      const rtId = String(input?.runtime_id ?? "");
      const idx = fixture.runtimes.findIndex((r) => r.runtime_id === rtId);
      if (idx < 0) throw new Error(`未找到运行时 \`${rtId}\``);
      const updated: RuntimeView = {
        ...fixture.runtimes[idx],
        enabled: input.enabled ?? fixture.runtimes[idx].enabled,
        binary_path:
          input.binary_path !== undefined
            ? input.binary_path
            : fixture.runtimes[idx].binary_path,
        default_model:
          input.default_model !== undefined
            ? input.default_model
            : fixture.runtimes[idx].default_model,
        default_reasoning_effort:
          input.default_reasoning_effort !== undefined
            ? input.default_reasoning_effort
            : fixture.runtimes[idx].default_reasoning_effort,
        env: input.env ?? fixture.runtimes[idx].env,
        extra_args: input.extra_args ?? fixture.runtimes[idx].extra_args,
      };
      fixture.runtimes[idx] = updated;
      return { ...updated };
    }
    case "list_prompt_templates":
    case "list_plugin_extensions":
    case "list_plugin_bundles":
    case "channel_plugin_list":
    case "channel_account_list":
    case "channel_pairing_list":
    case "channel_contacts_list":
    case "list_notification_channels":
    case "list_eval_cases":
    case "list_rsi_proposals":
      return [];
    case "get_metrics_summary":
      return {
        total_runs: 0,
        failed_runs: 0,
        first_pass_rate: 100,
        total_retries: 0,
        total_reworks: 0,
        total_fallbacks: 0,
        avg_node_duration_ms: 0,
        total_duration_ms: 0,
        total_input_tokens: 0,
        total_output_tokens: 0,
        total_estimated_cost_usd: 0,
        by_runtime: [],
        by_node: [],
        recent: [],
      };
    case "get_fleet_audit":
      return {
        report: {
          flows_count: 0,
          nodes_total: 0,
          node_first_pass_rate: 1,
          artifacts_total: 0,
          artifact_first_pass_rate: 1,
          avg_artifact_versions: 0,
          total_incidents: 0,
          top_incidents: [],
          by_model: [],
          by_template_version: [],
          active_overlays_count: 0,
          ineffective_overlays_count: 0,
        },
        recent_incidents: [],
        overlays: [],
      };
    case "validate_workflow_yaml":
      return { valid: true, id: "preview", version: "1.0.0", node_count: 0, error: null };
    case "market_publish_from_yaml":
      return {
        id: String(params.id ?? "custom"),
        name: String(params.name ?? params.id ?? "custom"),
        version: String(params.version ?? "1.0.0"),
        description: String(params.description ?? ""),
        tags: Array.isArray(params.tags) ? params.tags.map(String) : [],
        readonly: false,
        builtin: false,
        source_kind: "custom",
        plugin_id: null,
        entry_key: `${String(params.id ?? "custom")}@${String(params.version ?? "1.0.0")}`,
      };
    case "save_agent": {
      const input = (params.input ?? {}) as Record<string, unknown>;
      return {
        ...input,
        id: String(input.id ?? "custom-agent"),
        name: String(input.name ?? input.id ?? "custom-agent"),
        is_builtin: false,
        source: "user",
        updated_at: nowIso(),
      };
    }
    case "get_security_policy_status":
      return {
        mode: "strict",
        locked_by_policy: false,
        lock_reason: null,
        allowed_sources: [],
        require_locked: true,
        require_auditor: false,
        allow_unsigned_native: false,
        allow_cargo_source_build: false,
        npm_ignore_scripts: true,
        warnings: [],
      };
    case "verify_plugins_lock":
      return null;
    case "ports_list":
      return fixture.ports.map((p) => ({ ...p }));
    case "pty_list":
      return fixture.ptys.map((p) => ({ ...p }));
    case "pty_open":
      return {
        session_id: String(params.session_id ?? `pty-${Date.now()}`),
        cwd: String(params.cwd ?? fixture.hostInfo.home_dir),
        shell: "bash",
        already_existed: false,
        backlog_b64: "",
      };
    case "pty_write":
    case "pty_resize":
    case "pty_close":
      return null;
    case "daemon_status":
      return { ...fixture.daemonStatus };
    case "daemon_logs": {
      const tail = typeof params.tail_lines === "number" ? params.tail_lines : 200;
      const lines = fixture.daemonLogs.slice(-tail);
      return {
        log_path: `${fixture.daemonStatus.data_dir}/logs/daemon.log`,
        lines,
        truncated: fixture.daemonLogs.length > tail,
      } satisfies DaemonLogsDto;
    }
    case "fs_list_dir":
      return {
        path: String(params.path ?? fixture.hostInfo.home_dir),
        parent: "/",
        home_dir: fixture.hostInfo.home_dir,
        path_sep: "/",
        entries: fixture.workspaces.map((ws) => ({
          name: ws.name,
          path: ws.root_path,
          is_dir: true,
          is_symlink: false,
          size_bytes: 0,
          is_git_repo: true,
          has_skill_md: false,
        })),
      };
    case "fs_read_file":
      return {
        path: String(params.path ?? ""),
        name: "README.md",
        size_bytes: 32,
        mime: "text/markdown",
        encoding: "utf8",
        content: `# ${host.name}\n浏览器预览模拟文件\n`,
        truncated: false,
      };
    case "fs_search_files":
      return [];
    case "remote_access_status":
      return { ...fixture.remoteAccess };
    case "remote_access_list_devices":
      return fixture.devices.map((d) => ({ ...d }));
    case "remote_access_configure": {
      const input = params as RemoteAccessConfigureInput;
      const nextEnabled = input.enabled ?? fixture.remoteAccess.enabled;
      fixture.remoteAccess = {
        ...fixture.remoteAccess,
        enabled: nextEnabled,
        listening: nextEnabled,
        bind_addr: input.bind_addr ?? fixture.remoteAccess.bind_addr,
        port: input.port ?? fixture.remoteAccess.port,
        active_port: nextEnabled ? input.port ?? fixture.remoteAccess.port : null,
        access_scope: input.access_scope ?? fixture.remoteAccess.access_scope,
        advertised_url:
          input.advertised_url !== undefined
            ? input.advertised_url
            : fixture.remoteAccess.advertised_url,
        host_name: input.host_name ?? fixture.remoteAccess.host_name,
      };
      return { ...fixture.remoteAccess };
    }
    case "remote_access_create_pairing": {
      const ttl = typeof params.ttl_secs === "number" ? params.ttl_secs : 600;
      const expiresAt = new Date(Date.now() + ttl * 1000).toISOString();
      const shortCode = "ZF-9137-R4M8";
      const fp = fixture.remoteAccess.spki_sha256 ?? makeMockFingerprint(host.id);
      fixture.remoteAccess.active_pairing_expires_at = expiresAt;
      return {
        uri: `zf://pair?v=1&id=${encodeURIComponent(fixture.remoteAccess.instance_id)}&name=${encodeURIComponent(fixture.remoteAccess.host_name)}&fp=${fp}&code=${shortCode}&addrs=${fixture.remoteAccess.addresses.join(",")}`,
        short_code: shortCode,
        spki_sha256: fp,
        expires_at: expiresAt,
        addresses: [...fixture.remoteAccess.addresses],
      } satisfies PairingSession;
    }
    case "remote_access_revoke_device": {
      const deviceId = String(params.device_id ?? "").trim();
      const dev = fixture.devices.find((d) => d.device_id === deviceId);
      if (!dev) throw new Error(`未找到已配对设备 \`${deviceId}\``);
      dev.revoked_at = nowIso();
      dev.online = false;
      fixture.remoteAccess.paired_device_count = fixture.devices.filter((d) => !d.revoked_at).length;
      fixture.remoteAccess.online_device_count = fixture.devices.filter(
        (d) => d.online && !d.revoked_at
      ).length;
      return { ...dev };
    }
    case "remote_access_reset_identity": {
      fixture.devices = [];
      fixture.remoteAccess.spki_sha256 = makeMockFingerprint(`${host.id}-${Date.now()}`);
      fixture.remoteAccess.paired_device_count = 0;
      fixture.remoteAccess.online_device_count = 0;
      fixture.remoteAccess.active_pairing_expires_at = null;
      return { ...fixture.remoteAccess };
    }
    default:
      throw new Error(`预览模式暂未模拟远端 RPC 方法: \`${method}\` (${hostId})`);
  }
}

export type LocalRpcDelegate = (
  method: string,
  params: Record<string, unknown>
) => Promise<unknown>;

/** 浏览器预览模式多机模拟后端集合。 */
export const mockHostBackend = {
  /** 执行统一 `host_rpc`（本机优先处理 `remote_access_*`，其余交由 `localDelegate`）。 */
  hostRpc: async (
    hostId: HostId,
    method: string,
    params: Record<string, unknown> = {},
    localDelegate?: LocalRpcDelegate
  ): Promise<unknown> => {
    const trimmed = hostId.trim();
    if (!trimmed) {
      throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 无效的 hostId`);
    }
    if (trimmed === LOCAL_HOST_ID) {
      const ra = handleLocalRemoteAccessRpc(method, params);
      if (ra !== undefined) return ra;
      if (localDelegate) {
        return localDelegate(method, params);
      }
      throw new Error(`预览模式未注册本机 RPC 委托: \`${method}\``);
    }
    return handleRemoteRpc(trimmed, method, params);
  },

  /** 获取完整主机清单、状态快照与自动发现列表。 */
  hostsListInventory: async (): Promise<HostInventory> => ({
    hosts: mockHosts.map((h) => ({ ...h, port_forwards: [...h.port_forwards] })),
    statuses: mockHosts.map((h) => mockStatuses.get(h.id) ?? disconnectedSnapshot(h.id)),
    ssh_config_hosts: [
      {
        alias: "dev-linux",
        hostname: "10.0.0.42",
        user: "ubuntu",
        port: 22,
        identity_file: "~/.ssh/id_ed25519",
        proxy_jump: null,
        source_file: "~/.ssh/config",
      },
      {
        alias: "staging-api",
        hostname: "10.0.1.20",
        user: "deploy",
        port: 2222,
        identity_file: "~/.ssh/id_ed25519",
        proxy_jump: "bastion",
        source_file: "~/.ssh/config",
      },
    ],
    wsl_distros: [
      { name: "Arch", state: "Running", version: 2, is_default: true },
      { name: "Ubuntu-24.04", state: "Stopped", version: 2, is_default: false },
    ],
    wsl_supported: true,
    local_remote_bins_dir: "~/.zeroflow/remote-bins",
  }),

  /** 保存或更新 SSH / WSL 主机配置。 */
  hostsSaveSsh: async (input: HostConfigInput): Promise<HostRecord> => {
    const id =
      input.id?.trim() ||
      (input.kind === "wsl"
        ? `wsl:${input.wsl_distro ?? input.name}`
        : `ssh:${input.name.trim().toLowerCase()}`);
    const now = nowIso();
    const existingIdx = mockHosts.findIndex((h) => h.id === id);
    const prev = existingIdx >= 0 ? mockHosts[existingIdx] : undefined;
    const saved: HostRecord = {
      id,
      kind: input.kind,
      name: input.name,
      ssh_host: input.ssh_host ?? null,
      ssh_user: input.ssh_user ?? null,
      ssh_port: input.ssh_port ?? null,
      ssh_identity_file: input.ssh_identity_file ?? null,
      ssh_proxy_jump: input.ssh_proxy_jump ?? null,
      ssh_extra_args: input.ssh_extra_args ? [...input.ssh_extra_args] : [],
      wsl_distro: input.wsl_distro ?? null,
      wsl_user: input.wsl_user ?? null,
      pair_instance_id: prev?.pair_instance_id ?? null,
      pair_spki_sha256: prev?.pair_spki_sha256 ?? null,
      pair_device_id: prev?.pair_device_id ?? null,
      pair_addrs: prev?.pair_addrs ?? [],
      pair_url: prev?.pair_url ?? null,
      last_reachable_addr: prev?.last_reachable_addr ?? null,
      credential_ref: prev?.credential_ref ?? null,
      remote_binary_path: input.remote_binary_path ?? null,
      local_server_binary: input.local_server_binary ?? null,
      remote_data_dir: input.remote_data_dir ?? null,
      default_workspace_path: input.default_workspace_path ?? null,
      bootstrap_command: input.bootstrap_command ?? null,
      port_forwards:
        input.port_forwards !== undefined && input.port_forwards !== null
          ? [...input.port_forwards]
          : prev?.port_forwards ?? [],
      last_connected_at: prev?.last_connected_at ?? null,
      created_at: prev?.created_at ?? now,
      updated_at: now,
    };
    if (existingIdx >= 0) {
      mockHosts[existingIdx] = saved;
    } else {
      mockHosts.push(saved);
      mockStatuses.set(id, disconnectedSnapshot(id));
    }
    return { ...saved };
  },

  /** 解析模拟配对链接并添加已配对主机。 */
  hostsPairAdd: async (uri: string, nameOverride?: string | null): Promise<HostRecord> => {
    if (!uri.trim().startsWith("zf://pair?")) {
      throw new Error("配对链接协议非法，必须以 zf://pair? 开头");
    }
    const query = uri.trim().slice("zf://pair?".length);
    const params = new URLSearchParams(query);
    const instanceId = params.get("id")?.trim() || `paired-${Date.now()}`;
    const name = nameOverride?.trim() || params.get("name")?.trim() || instanceId;
    const fp = params.get("fp")?.trim() || makeMockFingerprint(instanceId);
    const addrs = (params.get("addrs") ?? "")
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const url = params.get("url")?.trim() || null;
    const id = `pair:${instanceId}`;
    const now = nowIso();
    const record: HostRecord = {
      id,
      kind: "paired",
      name,
      ssh_host: null,
      ssh_user: null,
      ssh_port: null,
      ssh_identity_file: null,
      ssh_proxy_jump: null,
      ssh_extra_args: [],
      wsl_distro: null,
      wsl_user: null,
      pair_instance_id: instanceId,
      pair_spki_sha256: fp,
      pair_device_id: `dev-preview-${Date.now()}`,
      pair_addrs: addrs,
      pair_url: url,
      last_reachable_addr: url ?? addrs[0] ?? null,
      credential_ref: `vault:remote:pair:${id}:token`,
      remote_binary_path: null,
      local_server_binary: null,
      remote_data_dir: null,
      default_workspace_path: null,
      bootstrap_command: null,
      port_forwards: [],
      last_connected_at: now,
      created_at: now,
      updated_at: now,
    };
    const idx = mockHosts.findIndex((h) => h.id === id);
    if (idx >= 0) {
      mockHosts[idx] = record;
    } else {
      mockHosts.push(record);
    }
    mockStatuses.set(id, disconnectedSnapshot(id));
    return { ...record };
  },

  /** 删除主机记录及其模拟状态与活跃端口转发。 */
  hostsDelete: async (hostId: HostId): Promise<void> => {
    const idx = mockHosts.findIndex((h) => h.id === hostId);
    if (idx >= 0) mockHosts.splice(idx, 1);
    mockStatuses.delete(hostId);
    delete remoteFixtures[hostId];
    mockActiveForwards = mockActiveForwards.filter((f) => f.host_id !== hostId);
    broadcastForwards(hostId);
  },

  /** 模拟连接指定主机并广播状态事件。 */
  hostsConnect: async (hostId: HostId): Promise<HostStatusSnapshot> => {
    const host = mockHosts.find((h) => h.id === hostId);
    if (!host) {
      throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 未找到远程主机 \`${hostId}\``);
    }
    const fixture = getOrCreateFixture(host);
    const prev = mockStatuses.get(hostId);
    const snapshot: HostStatusSnapshot = {
      host_id: hostId,
      phase: "connected",
      message: host.kind === "paired" ? "TLS 1.3 配对通道已连接" : "SSH/WSL 通道已连接",
      error_code: null,
      recoverable: true,
      attempt: 0,
      next_retry_ms: null,
      detected_os: fixture.hostInfo.os,
      detected_arch: fixture.hostInfo.arch,
      checked_paths: host.remote_binary_path ? [host.remote_binary_path] : [],
      expected_local_binary_path: null,
      remote_binary_used: host.remote_binary_path ?? null,
      remote_has_cargo: host.kind !== "paired",
      remote_has_curl: host.kind !== "paired",
      can_auto_install_rust: false,
      upgrade_available: prev?.upgrade_available ?? false,
      remote_protocol: 2,
      remote_version: fixture.hostInfo.zf_version,
      host_info: fixture.hostInfo,
      daemon_status: fixture.daemonStatus,
      logs: [...(prev?.logs ?? []), `[${nowIso()}] 已连接 ${host.name}`],
      updated_at: nowIso(),
    };
    host.last_connected_at = nowIso();
    broadcastStatus(snapshot);
    return snapshot;
  },

  /** 模拟断开指定主机连接（不影响远端 daemon）。 */
  hostsDisconnect: async (hostId: HostId): Promise<HostStatusSnapshot> => {
    const prev = mockStatuses.get(hostId);
    const snapshot: HostStatusSnapshot = {
      ...disconnectedSnapshot(hostId),
      logs: [...(prev?.logs ?? []), `[${nowIso()}] 已断开本地通道（远端守护进程保持运行）`],
    };
    mockActiveForwards = mockActiveForwards.filter((f) => f.host_id !== hostId);
    broadcastStatus(snapshot);
    broadcastForwards(hostId);
    return snapshot;
  },

  /** 模拟立即重连指定主机。 */
  hostsReconnectNow: async (hostId: HostId): Promise<HostStatusSnapshot> =>
    mockHostBackend.hostsConnect(hostId),

  /** 模拟探测 SSH / WSL 主机环境。 */
  hostsTestConnection: async (input: HostConfigInput): Promise<RemoteProbeResult> => ({
    reachable: true,
    os: "linux",
    arch: "x86_64",
    hostname: input.name,
    username: input.ssh_user ?? input.wsl_user ?? "developer",
    home_dir: "/home/developer",
    zf_binary: input.remote_binary_path ?? "/home/developer/.zeroflow-server/bin/zf",
    zf_version: "0.1.0",
    zf_protocol: 2,
    zf_build_id: "preview-build",
    supports_attach: true,
    daemon_running: true,
    daemon_pid: 18422,
    has_prev_backup: true,
    local_deploy_candidate: null,
    message: `预览模式：模拟探测 ${input.name} 成功`,
    logs: [`[Probe] ${input.name} 可达（linux/x86_64）`],
  }),

  /** 模拟原子升级远端 `zf` 二进制。 */
  hostsUpgradeRemote: async (
    hostId: HostId,
    _localBin?: string | null,
    _force = false
  ): Promise<RemoteUpgradeResult> => {
    const { host, fixture } = assertConnectedRemote(hostId);
    fixture.hostInfo.zf_version = "0.1.0";
    fixture.daemonStatus.version = "0.1.0";
    fixture.daemonStatus.has_prev_backup = true;
    const prev = mockStatuses.get(hostId)!;
    broadcastStatus({
      ...prev,
      upgrade_available: false,
      remote_version: "0.1.0",
      host_info: { ...fixture.hostInfo },
      daemon_status: { ...fixture.daemonStatus },
      logs: [...prev.logs, `[Upgrade] 已原子升级至 0.1.0`],
      updated_at: nowIso(),
    });
    return {
      ok: true,
      host_id: host.id,
      deployed_path: host.remote_binary_path ?? "/home/ubuntu/.zeroflow-server/bin/zf",
      remote_version: "0.1.0",
      remote_protocol: 2,
      daemon_status: { ...fixture.daemonStatus },
      rolled_back: false,
    };
  },

  /** 模拟原子回滚远端 `zf` 二进制至 `zf.prev`。 */
  hostsRollbackRemote: async (hostId: HostId): Promise<RemoteRollbackResult> => {
    const { host, fixture } = assertConnectedRemote(hostId);
    return {
      ok: true,
      host_id: host.id,
      restored_path: host.remote_binary_path ?? "/home/ubuntu/.zeroflow-server/bin/zf",
      remote_version: fixture.hostInfo.zf_version,
      remote_protocol: 2,
      daemon_status: { ...fixture.daemonStatus },
    };
  },

  /** 模拟本机或远端守护进程运维动作。 */
  hostsDaemonAction: async (
    hostId: HostId,
    action: DaemonAction,
    opts?: { tailLines?: number | null; force?: boolean; binaryPath?: string | null }
  ): Promise<unknown> => {
    const tail = opts?.tailLines ?? 200;
    if (hostId === LOCAL_HOST_ID) {
      if (action === "status") {
        return {
          running: true,
          pid: 1001,
          protocol: 2,
          version: "0.1.0",
          data_dir: "~/.zeroflow",
          endpoint: "~/.zeroflow/daemon.sock",
          started_at: INITIAL_TIME,
          connected_clients: 1,
          bot_count: 2,
          enabled_bot_count: 2,
          os: "macos",
          arch: "aarch64",
          uptime_secs: 7200,
          active_flows: 1,
          active_ptys: 0,
          remote_listener: { ...localRemoteAccess },
        } satisfies DaemonStatusDto;
      }
      if (action === "logs") {
        return {
          log_path: "~/.zeroflow/logs/daemon.log",
          lines: [
            "[2027-01-01T07:00:00Z] local zf-daemon started",
            "[2027-01-01T07:10:00Z] preview mode healthy",
          ],
          truncated: false,
        } satisfies DaemonLogsDto;
      }
      return action === "restart" ? { restarting: true } : { stopping: true };
    }
    const { fixture } = assertConnectedRemote(hostId);
    if (action === "status") return { ...fixture.daemonStatus };
    if (action === "logs") {
      return {
        log_path: `${fixture.daemonStatus.data_dir}/logs/daemon.log`,
        lines: fixture.daemonLogs.slice(-tail),
        truncated: fixture.daemonLogs.length > tail,
      } satisfies DaemonLogsDto;
    }
    return action === "restart"
      ? { restarting: true, old_pid: fixture.daemonStatus.pid }
      : { stopping: true };
  },

  /** 探测指定主机监听端口列表。 */
  hostsListPorts: async (hostId: HostId): Promise<ListeningPort[]> => {
    if (hostId === LOCAL_HOST_ID) {
      return [
        {
          port: 1420,
          bind_addr: "127.0.0.1",
          pid: 3102,
          process_name: "node",
          command_preview: "vite --port 1420",
          cwd: "/workspace/ZeroFlow/apps/desktop",
          workspace_id: null,
          protocol_hint: "http",
        },
      ];
    }
    const { fixture } = assertConnectedRemote(hostId);
    return fixture.ports.map((p) => ({ ...p }));
  },

  /** 模拟开启端口转发。 */
  hostsForwardPort: async (
    hostId: HostId,
    remotePort: number,
    opts?: { localPort?: number | null; autoRestore?: boolean }
  ): Promise<ActiveForward> => {
    const { host } = assertConnectedRemote(hostId);
    const localPort = opts?.localPort && opts.localPort > 0 ? opts.localPort : 10000 + remotePort;
    const ruleId = `pf-${Date.now()}`;
    const rule: PortForwardRule = {
      id: ruleId,
      remote_port: remotePort,
      local_port: localPort,
      label: null,
      auto_restore: opts?.autoRestore ?? true,
      created_at: nowIso(),
    };
    host.port_forwards.push(rule);
    const forward: ActiveForward = {
      rule_id: ruleId,
      host_id: hostId,
      remote_host: "127.0.0.1",
      remote_port: remotePort,
      local_port: localPort,
      status: "active",
      error: null,
      auto_restore: rule.auto_restore,
      via: host.kind === "paired" ? "wss" : "ssh_control_master",
    };
    mockActiveForwards.push(forward);
    broadcastForwards(hostId);
    return forward;
  },

  /** 模拟停止端口转发。 */
  hostsStopForward: async (hostId: HostId, ruleId: string): Promise<void> => {
    mockActiveForwards = mockActiveForwards.filter(
      (f) => !(f.host_id === hostId && f.rule_id === ruleId)
    );
    const host = mockHosts.find((h) => h.id === hostId);
    if (host) {
      host.port_forwards = host.port_forwards.filter((r) => r.id !== ruleId);
    }
    broadcastForwards(hostId);
  },

  /** 列出活跃端口转发。 */
  hostsListPortForwards: async (hostId?: HostId | null): Promise<ActiveForward[]> =>
    (hostId ? mockActiveForwards.filter((f) => f.host_id === hostId) : mockActiveForwards).map(
      (f) => ({ ...f })
    ),

  /** 模拟跨机配置复制（拦截同机与离线/未知远端，自动剥离敏感字段并给出中文提示）。 */
  hostsCopyConfig: async (
    fromHostId: HostId,
    toHostId: HostId,
    kind: CopyConfigKind,
    ids?: string[] | null
  ): Promise<CopyConfigResult> => {
    const from = fromHostId.trim();
    const to = toHostId.trim();
    if (!from || !to) {
      throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 源主机与目标主机 ID 不能为空`);
    }
    if (from === to) {
      throw new Error(`源主机与目标主机不能相同（${from}）`);
    }
    if (from !== LOCAL_HOST_ID) {
      assertConnectedRemote(from);
    }
    if (to !== LOCAL_HOST_ID) {
      assertConnectedRemote(to);
    }
    const copiedIds = ids && ids.length > 0 ? [...ids] : [`sample-${kind}`];
    return {
      ok: true,
      from_host_id: from,
      to_host_id: to,
      kind,
      copied_count: copiedIds.length,
      copied_ids: copiedIds,
      skipped_secret_fields: kind === "mcp" ? ["env.API_KEY"] : [],
      skipped_items: [],
      errors: [],
      skipped_secrets_notice:
        "预览模式：已自动剥离敏感字段/凭据引用（密钥、令牌、密码或 vault: 引用不会跨机复制）。",
    };
  },

  /** 联邦聚合工作区（本机 + 所有在线远端）。 */
  federatedListWorkspaces: async (
    localWorkspaces: WorkspaceRecord[]
  ): Promise<FederatedResult<WorkspaceRecord>> => {
    const items: FederatedResult<WorkspaceRecord>["items"] = localWorkspaces.map((item) => ({
      host_id: LOCAL_HOST_ID,
      item,
    }));
    for (const host of mockHosts) {
      if (mockStatuses.get(host.id)?.phase !== "connected") continue;
      const fixture = getOrCreateFixture(host);
      for (const ws of fixture.workspaces) {
        items.push({ host_id: host.id, item: { ...ws } });
      }
    }
    return { items, host_errors: [] };
  },

  /** 联邦聚合工作流总览。 */
  federatedListFlows: async (
    localFlows: FlowOverview[]
  ): Promise<FederatedResult<FlowOverview>> => ({
    items: localFlows.map((item) => ({ host_id: LOCAL_HOST_ID, item })),
    host_errors: [],
  }),

  /** 联邦聚合审批记录。 */
  federatedListApprovals: async (
    localApprovals: ApprovalRecord[]
  ): Promise<FederatedResult<ApprovalRecord>> => ({
    items: localApprovals.map((item) => ({ host_id: LOCAL_HOST_ID, item })),
    host_errors: [],
  }),

  /** 联邦聚合助手列表。 */
  federatedListAssistants: async (
    localBots: BotSummaryRecord[]
  ): Promise<FederatedResult<BotSummaryRecord>> => ({
    items: localBots.map((item) => ({ host_id: LOCAL_HOST_ID, item })),
    host_errors: [],
  }),

  /** 联邦聚合工作树列表。 */
  federatedListWorktrees: async (
    localWorktrees: WorktreeInfo[]
  ): Promise<FederatedResult<WorktreeInfo>> => ({
    items: localWorktrees.map((item) => ({ host_id: LOCAL_HOST_ID, item })),
    host_errors: [],
  }),

  /** 联邦聚合看门狗健康检查。 */
  federatedWatchdogHealth: async (
    localHealth: WatchdogHealthItem[]
  ): Promise<FederatedResult<WatchdogHealthItem>> => ({
    items: localHealth.map((item) => ({ host_id: LOCAL_HOST_ID, item })),
    host_errors: [],
  }),
};

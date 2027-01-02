/**
 * 浏览器预览模式多机远程连接、端口转发、被控端配对与联邦聚合内存模拟后端。
 *
 * 设计约束：
 * - 严格模拟 Rust `HostManager` 的隔离语义：离线或未知远端 `hostId` 必须抛出 `HOST_OFFLINE`，绝不静默回退 `"local"`；
 * - 状态变更会派发 `CustomEvent("zf:mock-event")`，驱动 `HostStore` 与桌面端预览 UI 实时响应；
 * - 预置 1 台已连接 SSH 主机（`ssh:prod-dev`，带可升级标记）与 1 台已连接配对主机（`pair:gpu-lab-01`）。
 */
import { handleMockRemoteRuntimeV3Rpc } from "./mockRuntimeV3";
import { enrichMockRuntimesV3 } from "./mockRuntimeV3Fixtures";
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
  type FlowDetail,
  type FlowOverview,
  type FlowRecord,
  type TranscriptItemRecord,
  type WorkspaceBranchSnapshot,
  type WorkspaceWorktreeConfig,
  type ApprovalRecord,
  type ActionItemRecord,
  type BotAuditLogRecord,
  type BotConfig,
  type BotDetailView,
  type BotMessageRecord,
  type BotSessionScopeSummary,
  type BotSummaryRecord,
  type BotTurnResponse,
  type CreateBotInput,
  type WorktreeInfo,
  type WatchdogHealthItem,
} from "../types";

import { PLAIN_CHAT_WORKFLOW_ID } from "../utils/plainChat";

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
  bots: BotConfig[];
  botMessages: Record<string, BotMessageRecord[]>;
  botMemory: Record<string, Record<string, string>>;
  botAuditLogs: BotAuditLogRecord[];
  actions: ActionItemRecord[];
  flows?: FlowRecord[];
  flowTranscripts?: Record<string, TranscriptItemRecord[]>;
}

let nextRemoteBotMsgId = 1000;

function makeMockRemoteBot(overrides: {
  id: string;
  name: string;
  description: string;
  avatar: string;
  tags: string[];
  runtime_id: string;
  model: string;
  allowed_hosts?: string[];
}): BotConfig {
  return {
    schema: "zeroflow-bot/v1",
    id: overrides.id,
    name: overrides.name,
    description: overrides.description,
    avatar: overrides.avatar,
    enabled: true,
    tags: overrides.tags,
    execution: {
      runtime_id: overrides.runtime_id,
      model: overrides.model,
      reasoning_effort: "medium",
      fallback_runtimes: [],
      working_dir_mode: "bot_home",
      max_concurrent_runs: 2,
      profiles: {},
    },
    work_mode: {
      reactive: true,
      quiet_hours: [],
      response_style: "简洁直接、先给结论",
      memory_write_policy: "trusted_only",
      heartbeat: {
        enabled: false,
        interval_secs: 900,
        checklist_file: "HEARTBEAT.md",
        silence_token: "HEARTBEAT_OK",
        max_daily_nudges: 12,
      },
      event_triggers: [],
      routines: [],
    },
    scopes: {
      workspaces: ["*"],
      workflows: ["*"],
      allow_shell_in_bot_home: false,
      extra_skills: [],
      extra_mcps: [],
    },
    autonomy: {
      read_state: "allow",
      write_memory: "allow",
      manage_action_items: "allow",
      start_plain_chat: "allow",
      start_workflow: "confirm",
      steer_workflow: "confirm",
      submit_approval: "confirm",
      propose_workflow_edit: "allow",
      publish_workflow_edit: "confirm",
      create_room: "allow",
      create_external_group: "confirm",
      send_external_message: "confirm",
      invite_external_member: "confirm",
      delegate_to_bot: "allow",
      delete_resources: "deny",
      custom: {},
    },
    group_policy: {
      respond_when: "mention_or_delegate",
      topics: [],
      allow_delegate_out: true,
      allow_delegate_in: true,
      max_bot_hops: 3,
      allow_create_group: true,
    },
    remote: {
      default_target_host: "local",
      allowed_hosts: overrides.allowed_hosts ?? ["local"],
    },
    workflow_bindings: [],
    channel_bindings: [],
  };
}

function remoteBotToSummary(hostId: HostId, cfg: BotConfig): BotSummaryRecord {
  return {
    id: cfg.id,
    name: cfg.name,
    description: cfg.description,
    avatar: cfg.avatar ?? null,
    enabled: cfg.enabled,
    tags: [...cfg.tags],
    runtime_id: cfg.execution.runtime_id ?? null,
    model: cfg.execution.model ?? null,
    config_path: `~/.zeroflow/bots/${cfg.id}/bot.toml`,
    config_hash: `preview-${hostId}`,
    created_at: INITIAL_TIME,
    updated_at: nowIso(),
  };
}

function remoteBotToDetail(fixture: MockRemoteFixture, cfg: BotConfig): BotDetailView {
  const mem = fixture.botMemory[cfg.id] ?? {
    "SOUL.md": `# ${cfg.name}\n`,
    "MEMORY.md": "",
    "HEARTBEAT.md": "",
  };
  return {
    config: structuredClone(cfg),
    bot_dir: `~/.zeroflow/bots/${cfg.id}`,
    config_path: `~/.zeroflow/bots/${cfg.id}/bot.toml`,
    memory_files: Object.keys(mem),
  };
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
    scan: enrichMockRuntimesV3([
      {
        id,
        display_name: displayName,
        cli_version: "1.4.2",
        binary_path: `/usr/local/bin/${id}`,
        online: true,
        authenticated: true,
        account_label: "dev@example.com",
        status_message: "已就绪",
        capabilities: {
          transport: id === "codex" ? "app-server" : "native-stream",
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
    ])[0],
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
    bots: [
      makeMockRemoteBot({
        id: "prod-ops-bot",
        name: "生产运维助手",
        description: "常驻 prod-dev，负责巡检 API 服务日志、端口转发与发布验证",
        avatar: "preset:glasses",
        tags: ["ops", "prod"],
        runtime_id: "codex",
        model: "gpt-5-codex",
        allowed_hosts: ["local", "ssh:prod-dev"],
      }),
    ],
    botMessages: {
      "prod-ops-bot": [
        {
          id: nextRemoteBotMsgId++,
          bot_id: "prod-ops-bot",
          session_scope: "desktop:main",
          role: "assistant",
          runtime_id: "codex",
          model_id: "gpt-5-codex",
          content: "prod-dev 在线：API 服务（8080）与 Vite 预览（5173）均健康运行，随时可协同巡检。",
          metadata_json: "{}",
          created_at: new Date(Date.now() - 4 * 60_000).toISOString(),
        },
      ],
    },
    botMemory: {
      "prod-ops-bot": {
        "SOUL.md": "# 生产运维助手\n\n常驻 prod-dev 主机，优先关注服务可用性、慢查询与端口健康。",
        "MEMORY.md": "- 8080 为 api-server，5173 为前端预览服务。\n",
        "HEARTBEAT.md": "- 核查 daemon 存活状态与异常日志。\n",
      },
    },
    botAuditLogs: [
      {
        id: "aud-prod-1",
        bot_id: "prod-ops-bot",
        action: "read_state",
        risk_level: "l0",
        decision: "allow",
        target_ref: "ports",
        payload_summary: "巡检远端监听端口 5173 / 8080 / 5432",
        created_at: INITIAL_TIME,
      },
    ],
    actions: [
      {
        id: "act-prod-1",
        title: "核查 prod-dev 二进制版本升级计划",
        description: "当前为 0.1.0-rc.1，可原子升级至最新稳定版",
        priority: "p2",
        status: "open",
        owner_kind: "bot",
        owner_ref: "prod-ops-bot",
        creator_bot_id: "prod-ops-bot",
        source: "desktop",
        linked_workspace_id: "ws-prod-api",
        linked_flow_id: null,
        linked_room_id: null,
        linked_external_chat_id: null,
        due_at: null,
        next_followup_at: null,
        last_nudged_at: null,
        created_at: INITIAL_TIME,
        updated_at: nowIso(),
      },
    ],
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
    bots: [
      makeMockRemoteBot({
        id: "gpu-trainer-bot",
        name: "算力训练助手",
        description: "常驻 gpu-lab-01，监控推理服务与显存队列",
        avatar: "preset:visor",
        tags: ["gpu", "ml"],
        runtime_id: "claude-code",
        model: "claude-sonnet-4-5",
        allowed_hosts: ["local"],
      }),
    ],
    botMessages: {
      "gpu-trainer-bot": [
        {
          id: nextRemoteBotMsgId++,
          bot_id: "gpu-trainer-bot",
          session_scope: "desktop:main",
          role: "assistant",
          runtime_id: "claude-code",
          model_id: "claude-sonnet-4-5",
          content: "GPU 算力节点 01 已就绪：uvicorn 推理服务（8000）正常监听。",
          metadata_json: "{}",
          created_at: new Date(Date.now() - 12 * 60_000).toISOString(),
        },
      ],
    },
    botMemory: {
      "gpu-trainer-bot": {
        "SOUL.md": "# 算力训练助手\n\n聚焦推理服务吞吐与显存占用告警。",
        "MEMORY.md": "- 默认项目目录：/data/projects/inference\n",
        "HEARTBEAT.md": "- 检查 8000 端口健康状态。\n",
      },
    },
    botAuditLogs: [],
    actions: [],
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
    bots: [],
    botMessages: {},
    botMemory: {},
    botAuditLogs: [],
    actions: [],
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
    case "list_flows": {
      const wsId = String(params.workspace_id ?? "");
      const list = (fixture.flows ?? []).filter((f) => !wsId || f.workspace_id === wsId);
      return list.map((f) => ({ ...f }));
    }
    case "start_flow": {
      const wsId = String(params.workspace_id ?? "");
      const ws = fixture.workspaces.find((w) => w.id === wsId);
      if (!ws) throw new Error(`远端主机「${host.name}」未找到工作区 \`${wsId}\``);
      const now = nowIso();
      const flowId =
        typeof params.flow_id === "string" && params.flow_id.trim()
          ? params.flow_id.trim()
          : `20270101-${Math.random().toString(16).slice(2, 6)}`;
      const yamlStr = String(params.workflow_yaml ?? "id: remote.workflow\n");
      const nameMatch = yamlStr.match(/^\s*name:\s*(.+)$/m);
      const idMatch = yamlStr.match(/^\s*id:\s*(.+)$/m);
      const created: FlowRecord = {
        flow_id: flowId,
        workspace_id: wsId,
        workflow_id: idMatch ? idMatch[1].trim().replace(/^["']|["']$/g, "") : "remote.workflow",
        workflow_name: nameMatch ? nameMatch[1].trim().replace(/^["']|["']$/g, "") : "远端工作流",
        workflow_version: "1.0.0",
        status: "running",
        workflow_yaml: yamlStr,
        inputs_json: JSON.stringify(params.inputs ?? {}),
        session_title: null,
        orchestrator_session_id: null,
        active_node_key: null,
        total_reworks: 0,
        total_human_turns: 0,
        created_at: now,
        updated_at: now,
      };
      if (!fixture.flows) fixture.flows = [];
      fixture.flows.unshift(created);
      if (!fixture.flowTranscripts) fixture.flowTranscripts = {};
      fixture.flowTranscripts[flowId] = [];
      return { ...created };
    }
    case "start_plain_chat": {
      const wsId = String(params.workspace_id ?? "");
      const ws = fixture.workspaces.find((w) => w.id === wsId);
      if (!ws) throw new Error(`远端主机「${host.name}」未找到工作区 \`${wsId}\``);
      const now = nowIso();
      const flowId = `20270101-${Math.random().toString(16).slice(2, 6)}`;
      const created: FlowRecord = {
        flow_id: flowId,
        workspace_id: wsId,
        workflow_id: PLAIN_CHAT_WORKFLOW_ID,
        workflow_name: "普通对话",
        workflow_version: "0.0.1",
        status: "running",
        workflow_yaml: "id: zeroflow:plain-chat\n",
        inputs_json: JSON.stringify({
          runtime_id: params.runtime_id ?? fixture.runtimes[0]?.runtime_id ?? "codex",
          model_id: params.model_id ?? null,
        }),
        session_title: null,
        orchestrator_session_id: null,
        active_node_key: null,
        total_reworks: 0,
        total_human_turns: 0,
        created_at: now,
        updated_at: now,
      };
      if (!fixture.flows) fixture.flows = [];
      fixture.flows.unshift(created);
      if (!fixture.flowTranscripts) fixture.flowTranscripts = {};
      fixture.flowTranscripts[flowId] = [];
      return { ...created };
    }
    case "get_flow_detail": {
      const wsId = String(params.workspace_id ?? "");
      const flowId = String(params.flow_id ?? "");
      const flow = (fixture.flows ?? []).find(
        (f) => f.flow_id === flowId && (!wsId || f.workspace_id === wsId)
      );
      if (!flow) {
        throw new Error(`远端主机「${host.name}」未找到流程 \`${flowId}\``);
      }
      const isPlain = flow.workflow_id === PLAIN_CHAT_WORKFLOW_ID;
      const detail: FlowDetail = {
        flow: { ...flow },
        nodes: isPlain
          ? []
          : [
              {
                flow_id: flow.flow_id,
                node_key: "start",
                parent_node_key: null,
                node_id: "start",
                title: "开始",
                dir_rel_path: "start",
                kind: "start",
                is_dynamic: false,
                mode: "auto",
                status: "completed",
                depends_on: [],
                outputs: [],
                active_output: null,
                agent_id: null,
                runtime_id: null,
                model_id: null,
                resume_session_id: null,
                last_summary: null,
                attempts: 1,
                rework_count: 0,
                human_turns: 0,
                started_at: flow.created_at,
                finished_at: flow.created_at,
              },
              {
                flow_id: flow.flow_id,
                node_key: "execute",
                parent_node_key: null,
                node_id: "execute",
                title: "执行阶段",
                dir_rel_path: "execute",
                kind: "task",
                is_dynamic: false,
                mode: "auto",
                status: "pending",
                depends_on: ["start"],
                outputs: [],
                active_output: null,
                agent_id: null,
                runtime_id: "codex",
                model_id: null,
                resume_session_id: null,
                last_summary: null,
                attempts: 0,
                rework_count: 0,
                human_turns: 0,
                started_at: null,
                finished_at: null,
              },
              {
                flow_id: flow.flow_id,
                node_key: "end",
                parent_node_key: null,
                node_id: "end",
                title: "结束",
                dir_rel_path: "end",
                kind: "end",
                is_dynamic: false,
                mode: "auto",
                status: "pending",
                depends_on: ["execute"],
                outputs: [],
                active_output: null,
                agent_id: null,
                runtime_id: null,
                model_id: null,
                resume_session_id: null,
                last_summary: null,
                attempts: 0,
                rework_count: 0,
                human_turns: 0,
                started_at: null,
                finished_at: null,
              },
            ],
        edges: isPlain
          ? []
          : [
              {
                flow_id: flow.flow_id,
                edge_id: "e-start-execute",
                scope_node_key: null,
                source_key: "start",
                source_output: "default",
                target_key: "execute",
                label: null,
                active: true,
              },
              {
                flow_id: flow.flow_id,
                edge_id: "e-execute-end",
                scope_node_key: null,
                source_key: "execute",
                source_output: "default",
                target_key: "end",
                label: null,
                active: true,
              },
            ],
        artifacts: [],
        approvals: [],
        agent_sessions: [],
        package_agents: [],
        readme_md: `# ${flow.workflow_name}\n`,
        resume_md: "",
        orchestrator_busy: false,
        active_nodes: [],
      };
      return detail;
    }
    case "list_transcripts": {
      const flowId = String(params.flow_id ?? "");
      return (fixture.flowTranscripts?.[flowId] ?? []).map((t) => ({ ...t }));
    }
    case "list_workspace_branches": {
      const wsId = String(params.workspace_id ?? "");
      const ws = fixture.workspaces.find((w) => w.id === wsId);
      if (!ws) throw new Error(`远端主机「${host.name}」未找到工作区 \`${wsId}\``);
      const snap: WorkspaceBranchSnapshot = {
        is_git_repo: true,
        current_branch: "main",
        head_oid: "a1b2c3d4e5f6",
        is_detached: false,
        default_base: "main",
        local_branches: [
          {
            name: "main",
            is_remote: false,
            is_current: true,
            oid: "a1b2c3d4e5f6",
            checked_out_in_worktree: ws.root_path,
          },
        ],
        remote_branches: [],
      };
      return snap;
    }
    case "list_all_worktrees":
    case "list_workspace_worktrees": {
      const wsId = String(params.workspace_id ?? "");
      const ws = fixture.workspaces.find((w) => w.id === wsId);
      if (!ws) return [];
      const mainWt: WorktreeInfo = {
        workspace_id: ws.id,
        workspace_name: ws.name,
        path: ws.root_path,
        branch: "main",
        base_branch: "main",
        head_oid: "a1b2c3d",
        is_main: true,
        is_zeroflow: false,
        flow_id: null,
        task_key: null,
        dirty_files_count: 0,
        dirty_preview: [],
        ahead_commits: 0,
        has_conflict: false,
        setup_state: "ready",
        bound_sessions: [],
      };
      return [mainWt];
    }
    case "get_workspace_worktree_config": {
      const cfg: WorkspaceWorktreeConfig = {
        default_base_branch: "main",
        branch_template: "zf/{slug}",
        shared_directories: [],
        copy_paths: [],
        setup_command: null,
        setup_timeout_secs: 300,
      };
      return cfg;
    }
    case "switch_workspace_branch":
      return { branch: String(params.branch ?? "main") };
    case "list_plugin_commands":
      return [];
    case "probe_runtime_commands":
      return { runtime_id: String(params.runtime_id ?? "codex"), commands: [] };
    case "list_all_flows_overview":
    case "list_approvals":
    case "list_shared_skills":
    case "list_shared_mcps":
    case "list_plugins":
    case "room_list":
    case "list_watchdog_health":
      return [];
    case "bot_list": {
      const tag = typeof params.tag === "string" ? params.tag : "";
      const enabledOnly = Boolean(params.enabled_only);
      return fixture.bots
        .filter((b) => (!enabledOnly || b.enabled) && (!tag || b.tags.includes(tag)))
        .map((b) => remoteBotToSummary(hostId, b));
    }
    case "bot_show": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`主机 \`${host.name}\` 未找到助手 \`${botId}\``);
      return remoteBotToDetail(fixture, bot);
    }
    case "bot_create": {
      const input = params as unknown as CreateBotInput;
      const id = String(input.id ?? "").trim();
      if (!id) throw new Error("助手 ID 不能为空");
      if (fixture.bots.some((b) => b.id === id)) throw new Error(`助手 \`${id}\` 已存在`);
      const created = makeMockRemoteBot({
        id,
        name: input.name?.trim() || id,
        description: input.description ?? "",
        avatar: input.avatar ?? "preset:hoodie",
        tags: input.tags ?? [],
        runtime_id: input.runtime_id ?? fixture.runtimes[0]?.runtime_id ?? "codex",
        model: input.model ?? fixture.runtimes[0]?.default_model ?? "default",
        allowed_hosts: input.remote?.allowed_hosts ?? ["local"],
      });
      if (input.remote) {
        created.remote = structuredClone(input.remote);
      }
      fixture.bots.push(created);
      fixture.botMemory[id] = {
        "SOUL.md": `# ${created.name}\n`,
        "MEMORY.md": "",
        "HEARTBEAT.md": "",
      };
      return remoteBotToDetail(fixture, created);
    }
    case "bot_update": {
      const cfg = params.config as BotConfig;
      const idx = fixture.bots.findIndex((b) => b.id === cfg.id);
      if (idx < 0) throw new Error(`主机 \`${host.name}\` 未找到助手 \`${cfg.id}\``);
      fixture.bots[idx] = structuredClone(cfg);
      return remoteBotToDetail(fixture, fixture.bots[idx]);
    }
    case "bot_set_enabled": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      bot.enabled = Boolean(params.enabled);
      return remoteBotToDetail(fixture, bot);
    }
    case "bot_delete": {
      const botId = String(params.bot_id ?? "");
      fixture.bots = fixture.bots.filter((b) => b.id !== botId);
      delete fixture.botMemory[botId];
      delete fixture.botMessages[botId];
      return null;
    }
    case "bot_clone": {
      const srcId = String(params.src_bot_id ?? "");
      const newId = String(params.new_bot_id ?? "").trim();
      const src = fixture.bots.find((b) => b.id === srcId);
      if (!src) throw new Error(`未找到源助手 \`${srcId}\``);
      const cloned = structuredClone(src);
      cloned.id = newId;
      cloned.name = typeof params.new_name === "string" && params.new_name.trim()
        ? params.new_name.trim()
        : `${src.name} 副本`;
      fixture.bots.push(cloned);
      fixture.botMemory[newId] = { ...(fixture.botMemory[srcId] ?? {}) };
      return remoteBotToDetail(fixture, cloned);
    }
    case "bot_mode_set": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      if (typeof params.reactive === "boolean") bot.work_mode.reactive = params.reactive;
      if (typeof params.heartbeat_enabled === "boolean") {
        bot.work_mode.heartbeat.enabled = params.heartbeat_enabled;
      }
      if (typeof params.heartbeat_interval_secs === "number") {
        bot.work_mode.heartbeat.interval_secs = params.heartbeat_interval_secs;
      }
      return remoteBotToDetail(fixture, bot);
    }
    case "bot_get_toml": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      const allowed = (bot.remote?.allowed_hosts ?? ["local"]).map((h) => `"${h}"`).join(", ");
      return {
        bot_id: botId,
        path: `~/.zeroflow/bots/${botId}/bot.toml`,
        content: `schema = "zeroflow-bot/v1"\nid = "${bot.id}"\nname = "${bot.name}"\ndescription = "${bot.description}"\n\n[remote]\ndefault_target_host = "${bot.remote?.default_target_host ?? "local"}"\nallowed_hosts = [${allowed}]\n`,
      };
    }
    case "bot_update_toml": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      const content = String(params.content ?? "");
      const nameMatch = content.match(/^\s*name\s*=\s*"([^"]*)"/m);
      if (nameMatch) bot.name = nameMatch[1];
      return remoteBotToDetail(fixture, bot);
    }
    case "bot_patch": {
      const botId = String(params.bot_id ?? "");
      const key = String(params.key ?? "").trim();
      const val = String(params.value ?? "").trim();
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      if (key === "name") bot.name = val;
      else if (key === "description") bot.description = val;
      else if (key === "execution.runtime_id") bot.execution.runtime_id = val || null;
      else if (key === "execution.model") bot.execution.model = val || null;
      else if (key === "remote.default_target_host") {
        bot.remote = {
          default_target_host: val || "local",
          allowed_hosts: bot.remote?.allowed_hosts ?? ["local"],
        };
      } else if (key === "remote.allowed_hosts") {
        bot.remote = {
          default_target_host: bot.remote?.default_target_host ?? "local",
          allowed_hosts: val
            .split(",")
            .map((s) => s.trim())
            .filter(Boolean),
        };
      }
      return remoteBotToDetail(fixture, bot);
    }
    case "bot_memory_list": {
      const botId = String(params.bot_id ?? "");
      return Object.keys(
        fixture.botMemory[botId] ?? { "SOUL.md": "", "MEMORY.md": "", "HEARTBEAT.md": "" }
      );
    }
    case "bot_memory_read": {
      const botId = String(params.bot_id ?? "");
      const file = String(params.file ?? "");
      return {
        bot_id: botId,
        file,
        content: fixture.botMemory[botId]?.[file] ?? "",
      };
    }
    case "bot_memory_write": {
      const botId = String(params.bot_id ?? "");
      const file = String(params.file ?? "");
      fixture.botMemory[botId] = fixture.botMemory[botId] ?? {};
      fixture.botMemory[botId][file] = String(params.content ?? "");
      return null;
    }
    case "bot_messages": {
      const botId = String(params.bot_id ?? "");
      const scope = String(params.session_scope ?? "desktop:main").trim() || "desktop:main";
      const limit = typeof params.limit === "number" ? params.limit : 200;
      return (fixture.botMessages[botId] ?? [])
        .filter((m) => m.session_scope === scope)
        .slice(-Math.max(1, limit));
    }
    case "bot_session_scopes": {
      const botId = String(params.bot_id ?? "");
      const list = fixture.botMessages[botId] ?? [];
      const map = new Map<string, BotSessionScopeSummary>();
      for (const m of list) {
        const cur = map.get(m.session_scope);
        if (cur) {
          cur.message_count += 1;
          if (m.created_at > cur.last_message_at) cur.last_message_at = m.created_at;
        } else {
          map.set(m.session_scope, {
            session_scope: m.session_scope,
            scope_kind: m.session_scope.startsWith("room:") ? "room" : "desktop",
            message_count: 1,
            last_message_at: m.created_at,
            display_name: null,
          });
        }
      }
      return Array.from(map.values());
    }
    case "bot_chat": {
      const botId = String(params.bot_id ?? "");
      const message = String(params.message ?? "");
      const scope = String(params.session_scope ?? "desktop:main").trim() || "desktop:main";
      const requestedHost =
        typeof params.target_host_id === "string" ? params.target_host_id.trim() : "";
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`主机 \`${host.name}\` 未找到助手 \`${botId}\``);
      const remoteCfg = bot.remote ?? { default_target_host: "local", allowed_hosts: ["local"] };
      const effectiveTarget = requestedHost || remoteCfg.default_target_host || "local";
      const allowed = remoteCfg.allowed_hosts.some((p) => p.trim() === "*" || p.trim() === effectiveTarget);
      if (!allowed) {
        const errMsg = `权限拒绝：远端助手「${bot.name}」（${bot.id}）未授权调度目标主机 \`${effectiveTarget}\``;
        throw new Error(errMsg);
      }
      const list = fixture.botMessages[botId] ?? [];
      list.push({
        id: nextRemoteBotMsgId++,
        bot_id: botId,
        session_scope: scope,
        role: "human",
        runtime_id: null,
        model_id: null,
        content: message,
        metadata_json: "{}",
        created_at: nowIso(),
      });
      const reply = `（来自远端 ${host.name} · ${bot.name}）已收到「${message}」。${
        effectiveTarget !== "local" ? `目标执行主机：${effectiveTarget}。` : ""
      }服务状态正常。`;
      const rt = bot.execution.runtime_id ?? fixture.runtimes[0]?.runtime_id ?? "codex";
      const model = bot.execution.model ?? fixture.runtimes[0]?.default_model ?? "default";
      list.push({
        id: nextRemoteBotMsgId++,
        bot_id: botId,
        session_scope: scope,
        role: "assistant",
        runtime_id: rt,
        model_id: model,
        content: reply,
        metadata_json: JSON.stringify(
          effectiveTarget !== "local" ? { target_host_id: effectiveTarget } : {}
        ),
        created_at: nowIso(),
      });
      fixture.botMessages[botId] = list;
      return {
        bot_id: botId,
        session_scope: scope,
        runtime_id: rt,
        model,
        reply,
        runtime_session_id: `mock-remote-${hostId}`,
      } satisfies BotTurnResponse;
    }
    case "bot_run_heartbeat": {
      const botId = String(params.bot_id ?? "");
      const bot = fixture.bots.find((b) => b.id === botId);
      if (!bot) throw new Error(`未找到助手 \`${botId}\``);
      return {
        bot_id: botId,
        silent: true,
        silence_token: "HEARTBEAT_OK",
        output: "HEARTBEAT_OK",
        runtime_id: bot.execution.runtime_id ?? "codex",
        model: bot.execution.model ?? "default",
      };
    }
    case "bot_audit_list":
      return fixture.botAuditLogs.filter((l) => !params.bot_id || l.bot_id === params.bot_id);
    case "action_list":
      return fixture.actions.map((a) => ({ ...a }));
    case "action_add": {
      const act: ActionItemRecord = {
        id: `act-${Date.now().toString(36).slice(-5)}`,
        title: String(params.title ?? "未命名行动项"),
        description: String(params.description ?? ""),
        priority: "p2",
        status: "open",
        owner_kind: String(params.owner_kind ?? "bot"),
        owner_ref: String(params.owner_ref ?? ""),
        creator_bot_id: typeof params.creator_bot_id === "string" ? params.creator_bot_id : null,
        source: "desktop",
        linked_workspace_id: null,
        linked_flow_id: null,
        linked_room_id: null,
        linked_external_chat_id: null,
        due_at: null,
        next_followup_at: null,
        last_nudged_at: null,
        created_at: nowIso(),
        updated_at: nowIso(),
      };
      fixture.actions.push(act);
      return { ...act };
    }
    case "action_done": {
      const id = String(params.id ?? "");
      const act = fixture.actions.find((a) => a.id === id);
      if (act) act.status = "done";
      return act ? { ...act } : null;
    }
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
    case "list_plugin_ui_slots":
      return [];
    case "render_plugin_declarative_ui": {
      const input = (params.input ?? {}) as {
        plugin_name?: string;
        slot_id?: string;
      };
      return {
        title: input.slot_id || "远端插件面板",
        subtitle: `${host.name} (${hostId}) · ${input.plugin_name || "unknown"}`,
        badge: { text: "远端", tone: "info" },
        blocks: [
          {
            type: "notice",
            tone: "info",
            content: `浏览器预览模式已将插件声明式渲染隔离路由至远端主机「${host.name}」。`,
          },
        ],
      };
    }
    case "invoke_plugin_ui_action": {
      const input = (params.input ?? {}) as {
        plugin_name?: string;
        slot_id?: string;
        action_id?: string;
      };
      return {
        plugin_name: String(input.plugin_name ?? ""),
        slot_id: String(input.slot_id ?? ""),
        action_id: String(input.action_id ?? ""),
        result: {
          message: `已在远端主机「${host.name}」执行动作 ${String(input.action_id ?? "")}`,
        },
      };
    }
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
    default: {
      const v3Res = handleMockRemoteRuntimeV3Rpc(host.id, fixture, method, params, (event, payload) =>
        emitMockHostEvent({ host_id: host.id, event, payload })
      );
      if (v3Res !== undefined) return v3Res;
      throw new Error(`预览模式暂未模拟远端 RPC 方法: \`${method}\` (${hostId})`);
    }
  }
}

export type LocalRpcDelegate = (
  method: string,
  params: Record<string, unknown>
) => Promise<unknown>;

const upgradedLegacyHosts = new Set<HostId>();

function isLegacyProtocolMockHost(host: HostRecord): boolean {
  if (host.kind === "paired") return false;
  if (upgradedLegacyHosts.has(host.id)) return false;
  const hay = `${host.id} ${host.name} ${host.ssh_host ?? ""}`.toLowerCase();
  return host.id === "ssh:staging-api" || hay.includes("legacy");
}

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
    if (isLegacyProtocolMockHost(host)) {
      const errMessage = `${HOST_ERROR_CODES.PROTOCOL_MISMATCH}: 远端 zf（version=0.1.0, protocol=1, supports_attach=false）不支持常驻附着协议 v2，请点击「一键升级」更新远端 zf`;
      const mismatchSnapshot: HostStatusSnapshot = {
        host_id: hostId,
        phase: "error",
        message: errMessage,
        error_code: HOST_ERROR_CODES.PROTOCOL_MISMATCH,
        recoverable: false,
        attempt: 0,
        next_retry_ms: null,
        detected_os: fixture.hostInfo.os,
        detected_arch: fixture.hostInfo.arch,
        checked_paths: [host.remote_binary_path ?? "/home/deploy/.zeroflow-server/bin/zf"],
        expected_local_binary_path: "~/.zeroflow/remote-bins/zf-linux-x86_64",
        remote_binary_used: host.remote_binary_path ?? "/home/deploy/.zeroflow-server/bin/zf",
        remote_has_cargo: true,
        remote_has_curl: true,
        can_auto_install_rust: false,
        upgrade_available: true,
        remote_protocol: 1,
        remote_version: "0.1.0",
        host_info: null,
        daemon_status: null,
        logs: [
          ...(prev?.logs ?? []),
          `[Probe] 发现远端 zf：/home/deploy/.zeroflow-server/bin/zf（version=0.1.0, protocol=1, attach=false）`,
          `[ERROR] ${errMessage}`,
        ],
        updated_at: nowIso(),
      };
      broadcastStatus(mismatchSnapshot);
      return mismatchSnapshot;
    }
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
  hostsTestConnection: async (input: HostConfigInput): Promise<RemoteProbeResult> => {
    const hay = `${input.id ?? ""} ${input.name} ${input.ssh_host ?? ""}`.toLowerCase();
    const isLegacy =
      input.kind !== "paired" &&
      !upgradedLegacyHosts.has(input.id ?? "") &&
      (hay.includes("staging-api") || hay.includes("legacy"));
    return {
      reachable: true,
      os: "linux",
      arch: "x86_64",
      hostname: input.name,
      username: input.ssh_user ?? input.wsl_user ?? "developer",
      home_dir: "/home/developer",
      zf_binary: input.remote_binary_path ?? "/home/developer/.zeroflow-server/bin/zf",
      zf_version: isLegacy ? "0.1.0" : "0.4.0",
      zf_protocol: isLegacy ? 1 : 2,
      zf_build_id: "preview-build",
      supports_attach: !isLegacy,
      daemon_running: !isLegacy,
      daemon_pid: isLegacy ? null : 18422,
      has_prev_backup: !isLegacy,
      local_deploy_candidate: null,
      message: isLegacy
        ? "连接成功：检测到旧版远端 zf（version=0.1.0，protocol=1），建议升级至协议 v2"
        : `预览模式：模拟探测 ${input.name} 成功`,
      logs: [`[Probe] ${input.name} 可达（linux/x86_64）`],
    };
  },

  /** 模拟原子升级远端 `zf` 二进制（同时支持在线小版本升级与离线 PROTOCOL_MISMATCH 升级恢复）。 */
  hostsUpgradeRemote: async (
    hostId: HostId,
    _localBin?: string | null,
    _force = false
  ): Promise<RemoteUpgradeResult> => {
    const host = mockHosts.find((h) => h.id === hostId);
    if (!host) {
      throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 未找到远程主机 \`${hostId}\``);
    }
    if (host.kind === "paired") {
      throw new Error(
        `主机 \`${host.name}\`（paired）不支持经由远程传输直接替换二进制，请在被控端本机升级`
      );
    }
    upgradedLegacyHosts.add(hostId);
    const fixture = getOrCreateFixture(host);
    fixture.hostInfo.zf_version = "0.4.0";
    fixture.daemonStatus.version = "0.4.0";
    fixture.daemonStatus.protocol = 2;
    fixture.daemonStatus.running = true;
    fixture.daemonStatus.has_prev_backup = true;
    const prev = mockStatuses.get(hostId) ?? disconnectedSnapshot(hostId);
    const deployedPath = host.remote_binary_path ?? "/home/ubuntu/.zeroflow-server/bin/zf";
    broadcastStatus({
      ...prev,
      phase: "connected",
      message: `已连接 ${fixture.hostInfo.hostname}`,
      error_code: null,
      recoverable: true,
      attempt: 0,
      next_retry_ms: null,
      remote_binary_used: deployedPath,
      upgrade_available: false,
      remote_protocol: 2,
      remote_version: "0.4.0",
      host_info: { ...fixture.hostInfo },
      daemon_status: { ...fixture.daemonStatus },
      logs: [...prev.logs, `[Upgrade] 已原子升级至 0.4.0（protocol=2）并完成握手`],
      updated_at: nowIso(),
    });
    host.last_connected_at = nowIso();
    return {
      ok: true,
      host_id: host.id,
      deployed_path: deployedPath,
      remote_version: "0.4.0",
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

  /** 联邦聚合助手列表（本机 + 全部已连接远端主机）。 */
  federatedListAssistants: async (
    localBots: BotSummaryRecord[]
  ): Promise<FederatedResult<BotSummaryRecord>> => {
    const items: FederatedResult<BotSummaryRecord>["items"] = localBots.map((item) => ({
      host_id: LOCAL_HOST_ID,
      item,
    }));
    for (const host of mockHosts) {
      if (mockStatuses.get(host.id)?.phase !== "connected") continue;
      const fixture = getOrCreateFixture(host);
      for (const bot of fixture.bots) {
        items.push({ host_id: host.id, item: remoteBotToSummary(host.id, bot) });
      }
    }
    return { items, host_errors: [] };
  },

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

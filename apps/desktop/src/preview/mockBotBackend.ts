// ZeroFlow v8.0 浏览器预览模式内存模拟后端（仅提供可自由增删改的演示数据，无写死角色枚举）。
import type {
  ActionItemRecord,
  ActionItemStatus,
  BotAuditLogRecord,
  BotConfig,
  BotDetailView,
  BotSummaryRecord,
  BotTomlView,
  BotMessageRecord,
  BotSessionScopeSummary,
  BotTurnResponse,
  BotWorkflowBindingConfig,
  ChannelAccountRecord,
  ChannelContactRecord,
  ChannelPairingRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  CreateActionItemInput,
  CreateBotInput,
  CreateRoomInput,
  DaemonServiceInstallDto,
  DaemonStatusDto,
  DmPolicy,
  GroupAccessPolicy,
  HeartbeatRunResult,
  RoomBlackboard,
  RoomDelegateResult,
  RoomDetailView,
  RoomMemberRecord,
  RoomMessageReaction,
  RoomMessageRecord,
  RoomSendResult,
  UpdateBotModeInput,
  UpsertChannelAccountInput,
  WorkflowOptimizationReportDto,
} from "../types";

const emitPreviewEvent = (event: string, payload: unknown) => {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent("zf:mock-event", { detail: { event, payload } }));
};

const nowIso = () => new Date().toISOString();

let mockDaemonRunning = true;
const mockDaemonStartedAt = nowIso();

function makeDefaultAutonomy(): BotConfig["autonomy"] {
  return {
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
  };
}

function makeBotConfig(overrides: Partial<BotConfig> & { id: string; name: string }): BotConfig {
  return {
    schema: "zeroflow-bot/v1",
    description: "",
    avatar: null,
    enabled: true,
    tags: [],
    execution: {
      runtime_id: "claude-code",
      model: "sonnet",
      reasoning_effort: "medium",
      fallback_runtimes: ["codex"],
      working_dir_mode: "bot_home",
      max_concurrent_runs: 2,
      profiles: {
        heartbeat: { runtime_id: "claude-code", model: "claude-haiku-4-5", reasoning_effort: "low" },
      },
    },
    work_mode: {
      reactive: true,
      quiet_hours: ["23:00-08:00"],
      response_style: "简洁直接、先给结论",
      memory_write_policy: "trusted_only",
      heartbeat: {
        enabled: true,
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
    autonomy: makeDefaultAutonomy(),
    group_policy: {
      respond_when: "mentioned_or_relevant",
      topics: [],
      allow_delegate_out: true,
      allow_delegate_in: true,
      max_bot_hops: 3,
      allow_create_group: true,
    },
    remote: {
      default_target_host: "local",
      allowed_hosts: ["local"],
    },
    workflow_bindings: [],
    channel_bindings: [],
    ...overrides,
  };
}

// 两个可自由编辑/删除的示例自定义助手（非预设固定角色）
const mockBots = new Map<string, BotConfig>([
  [
    "helper-ops",
    makeBotConfig({
      id: "helper-ops",
      name: "发布协调助手",
      description: "协助跟踪运行中工作流、审批进度与每周回顾例程",
      avatar: "preset:hoodie",
      tags: ["ops", "release"],
      remote: {
        default_target_host: "local",
        allowed_hosts: ["local", "ssh:prod-dev", "pair:gpu-lab-01"],
      },
      work_mode: {
        reactive: true,
        quiet_hours: ["23:00-08:00"],
        response_style: "简洁直接、列清待办与负责人",
        memory_write_policy: "trusted_only",
        heartbeat: {
          enabled: true,
          interval_secs: 900,
          checklist_file: "HEARTBEAT.md",
          silence_token: "HEARTBEAT_OK",
          max_daily_nudges: 12,
        },
        event_triggers: [
          {
            id: "evt-apr-watch",
            source: "zeroflow_event",
            events: ["approval-updated", "flow-updated"],
            action_prompt: "检查最新审批或流状态变更，如有阻塞则更新行动项。",
            cooldown_secs: 60,
            enabled: true,
          },
        ],
        routines: [
          {
            id: "routine-weekly",
            cron: "0 18 * * 5",
            timezone: "Asia/Shanghai",
            prompt: "汇总本周未闭环行动项与工作流首次通过率。",
            deliver_to: ["room:room-demo-01"],
            profile: "background",
            enabled: true,
          },
        ],
      },
      workflow_bindings: [
        {
          id: "wb-demo-1",
          workflow_id: "*",
          mode: "supervisor",
          workspace_id: null,
          description: "监听全站审批与异常事件",
          events: ["approval-updated", "flow-updated"],
          schedule: null,
          notify_target: "feishu-ops-app",
          auto_create_room: false,
          enabled: true,
        },
      ],
      channel_bindings: [
        {
          account_id: "feishu-ops-app",
          dm_policy: "pairing",
          group_policy: "allowlist",
          require_mention_in_group: true,
          ignore_mention_all: true,
          allowed_chats: [],
          allowed_users: [],
          is_primary: true,
        },
      ],
    }),
  ],
  [
    "helper-review",
    makeBotConfig({
      id: "helper-review",
      name: "质量复盘助手",
      description: "协助排查工作流返工热点并起草 YAML 优化草案",
      avatar: "preset:bob",
      tags: ["quality", "rsi"],
      workflow_bindings: [
        {
          id: "wb-demo-2",
          workflow_id: "demo-workflow",
          mode: "optimizer",
          workspace_id: null,
          description: "定时分析返工日志并提交优化建议",
          events: ["flow-updated"],
          schedule: null,
          notify_target: null,
          auto_create_room: false,
          enabled: true,
        },
      ],
    }),
  ],
]);

const mockMemory = new Map<string, Record<string, string>>([
  [
    "helper-ops",
    {
      "SOUL.md": "# helper-ops\n\n面向工程师的沉静发布协调助手：先给结论，再给待办与风险。",
      "MEMORY.md": "- 本周重点：完成 v8.0 桌面端与飞书多账号联调验收。\n",
      "HEARTBEAT.md": "- 检查是否存在超过 2 小时未处理的 P0/P1 审批。\n- 检查失败或阻塞的工作流。\n",
    },
  ],
  [
    "helper-review",
    {
      "SOUL.md": "# helper-review\n\n聚焦指标与证据，每次优化提案附带量化依据与 DAG 校验结果。",
      "MEMORY.md": "- 优先关注首次通过率低于 80% 的节点。\n",
      "HEARTBEAT.md": "- 扫描待审 RSI 提案。\n",
    },
  ],
]);

const mockActions: ActionItemRecord[] = [
  {
    id: "act-demo-1",
    title: "确认飞书测试机器人 WS 回调域名已放行",
    description: "联调环境验证多账号并发连接稳定性",
    priority: "p1",
    status: "open",
    owner_kind: "human",
    owner_ref: "owner",
    creator_bot_id: "helper-ops",
    source: "desktop",
    linked_workspace_id: null,
    linked_flow_id: "demo-workflow",
    linked_room_id: "room-demo-01",
    linked_external_chat_id: null,
    due_at: null,
    next_followup_at: null,
    last_nudged_at: null,
    created_at: nowIso(),
    updated_at: nowIso(),
  },
  {
    id: "act-demo-2",
    title: "审阅 demo-workflow 自愈策略优化草案",
    description: "由质量复盘助手生成的 DAG 校验通过草案",
    priority: "p2",
    status: "in_progress",
    owner_kind: "bot",
    owner_ref: "helper-review",
    creator_bot_id: "helper-review",
    source: "optimizer",
    linked_workspace_id: null,
    linked_flow_id: "demo-workflow",
    linked_room_id: "room-demo-01",
    linked_external_chat_id: null,
    due_at: null,
    next_followup_at: null,
    last_nudged_at: null,
    created_at: nowIso(),
    updated_at: nowIso(),
  },
];

const mockAuditLogs: BotAuditLogRecord[] = [
  {
    id: "aud-demo-1",
    bot_id: "helper-ops",
    action: "read_state",
    risk_level: "l0",
    decision: "allow",
    target_ref: "overview",
    payload_summary: "读取全局态势与待审批列表",
    created_at: nowIso(),
  },
  {
    id: "aud-demo-2",
    bot_id: "helper-ops",
    action: "propose_workflow_edit",
    risk_level: "l1",
    decision: "allow",
    target_ref: "demo-workflow",
    payload_summary: "生成工作流优化体检草案",
    created_at: nowIso(),
  },
];

const mockChannels: ChannelAccountRecord[] = [
  {
    id: "feishu-ops-app",
    kind: "feishu",
    display_name: "ZeroFlow 协调机器人",
    region: "feishu",
    transport: "websocket",
    app_id: "cli_demo_feishu_ops",
    secret_ref: "vault:channel:feishu-ops-app:app_secret",
    bot_external_id: "ou_bot_ops_demo",
    enabled: true,
    status: "connected",
    last_error: null,
    updated_at: nowIso(),
  },
  {
    id: "feishu-duty-app",
    kind: "feishu",
    display_name: "值守与审查备用账号",
    region: "feishu",
    transport: "websocket",
    app_id: "cli_demo_feishu_duty",
    secret_ref: "vault:channel:feishu-duty-app:app_secret",
    bot_external_id: "ou_bot_duty_demo",
    enabled: true,
    status: "connected",
    last_error: null,
    updated_at: nowIso(),
  },
];

const mockChannelContacts: ChannelContactRecord[] = [
  {
    account_id: "feishu-ops-app",
    external_user_id: "",
    external_chat_id: "oc_demo_ops_alert",
    chat_kind: "group",
    display_name: "研发值守飞书群",
    last_seen_at: nowIso(),
  },
  {
    account_id: "feishu-ops-app",
    external_user_id: "ou_demo_alice",
    external_chat_id: "oc_demo_dm_alice",
    chat_kind: "direct",
    display_name: "Alice",
    last_seen_at: nowIso(),
  },
  {
    account_id: "feishu-duty-app",
    external_user_id: "",
    external_chat_id: "oc_demo_review_group",
    chat_kind: "group",
    display_name: "代码审查通知群",
    last_seen_at: nowIso(),
  },
];

const mockPairings: ChannelPairingRecord[] = [
  {
    code: "839421",
    account_id: "feishu-ops-app",
    external_user_id: "ou_alice_demo",
    display_name: "Alice（示例待审）",
    status: "pending",
    expires_at: new Date(Date.now() + 3600_000).toISOString(),
    created_at: nowIso(),
  },
];

const mockRooms = new Map<string, CollaborationRoomRecord>([
  [
    "room-demo-01",
    {
      id: "room-demo-01",
      name: "v8.0 发布协作群",
      topic: "对齐飞书联调、审批闭环与工作流优化",
      blackboard: {
        goal: "完成 ZeroFlow v8.0 桌面端与 IM 通道端到端验收",
        linked_workspace_id: null,
        linked_flow_ids: ["demo-workflow"],
        notes: ["所有破坏性操作保持 L3 硬禁止", "群内 Bot 委托跳数上限为 3"],
      },
      primary_bot_id: "helper-ops",
      external_channel_kind: null,
      external_account_id: null,
      external_chat_id: null,
      max_bot_hops: 3,
      archived: false,
      created_at: nowIso(),
      avatar: "mark:trio",
    },
  ],
]);

const mockRoomMembers = new Map<string, RoomMemberRecord[]>([
  [
    "room-demo-01",
    [
      { room_id: "room-demo-01", member_kind: "human", member_id: "owner", display_name: "我", external_id: null, bound_account_id: null, joined_at: nowIso() },
      { room_id: "room-demo-01", member_kind: "human", member_id: "ou_alice_demo", display_name: "Alice", external_id: "ou_alice_demo", bound_account_id: null, joined_at: nowIso() },
      { room_id: "room-demo-01", member_kind: "bot", member_id: "helper-ops", display_name: "发布协调助手", external_id: null, bound_account_id: "feishu-ops-app", joined_at: nowIso() },
      { room_id: "room-demo-01", member_kind: "bot", member_id: "helper-review", display_name: "质量复盘助手", external_id: null, bound_account_id: null, joined_at: nowIso() },
    ],
  ],
]);

const mockRoomMessages = new Map<string, RoomMessageRecord[]>([
  [
    "room-demo-01",
    [
      {
        id: "msg-demo-1",
        room_id: "room-demo-01",
        sender_kind: "human",
        sender_id: "owner",
        external_message_id: null,
        reply_to_id: null,
        hop_depth: 0,
        content: "@helper-ops 请同步一下当前待办进度。",
        mentions: [{ kind: "bot", id: "helper-ops", display_name: "发布协调助手" }],
        reactions: [
          {
            emoji: "✅",
            actor_kind: "bot",
            actor_id: "helper-ops",
            actor_name: "发布协调助手",
            status: "done",
            created_at: new Date(Date.now() - 5 * 60_000).toISOString(),
          },
        ],
        card_state_json: null,
        created_at: new Date(Date.now() - 8 * 60_000).toISOString(),
      },
      {
        id: "msg-demo-2",
        room_id: "room-demo-01",
        sender_kind: "bot",
        sender_id: "helper-ops",
        external_message_id: null,
        reply_to_id: "msg-demo-1",
        hop_depth: 0,
        content: "当前共有 2 项未闭环行动项：飞书测试机器人回调域名放行（P1）、demo-workflow 优化草案审阅（P2）。@质量复盘助手 请补充最新校验结论。",
        mentions: [{ kind: "bot", id: "helper-review", display_name: "质量复盘助手" }],
        reactions: [
          {
            emoji: "✅",
            actor_kind: "bot",
            actor_id: "helper-review",
            actor_name: "质量复盘助手",
            status: "done",
            created_at: new Date(Date.now() - 2 * 60_000).toISOString(),
          },
        ],
        card_state_json: null,
        created_at: new Date(Date.now() - 5 * 60_000).toISOString(),
      },
      {
        id: "msg-demo-3",
        room_id: "room-demo-01",
        sender_kind: "bot",
        sender_id: "helper-review",
        external_message_id: null,
        reply_to_id: "msg-demo-2",
        hop_depth: 1,
        content: "@发布协调助手 收到！另外 @主人 优化草案已通过 DAG 静态校验，首次通过率预计可从 86% 提升至 93%，请确认是否安排本周灰度。",
        mentions: [
          { kind: "bot", id: "helper-ops", display_name: "发布协调助手" },
          { kind: "human", id: "owner", display_name: "我" },
        ],
        card_state_json: null,
        created_at: new Date(Date.now() - 2 * 60_000).toISOString(),
      },
    ],
  ],
]);

function toSummary(cfg: BotConfig): BotSummaryRecord {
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
    config_hash: "preview",
    created_at: nowIso(),
    updated_at: nowIso(),
  };
}

function toDetail(cfg: BotConfig): BotDetailView {
  const mem = mockMemory.get(cfg.id) ?? { "SOUL.md": "", "MEMORY.md": "", "HEARTBEAT.md": "" };
  return {
    config: structuredClone(cfg),
    bot_dir: `~/.zeroflow/bots/${cfg.id}`,
    config_path: `~/.zeroflow/bots/${cfg.id}/bot.toml`,
    memory_files: Object.keys(mem),
  };
}

function serializeSimpleToml(cfg: BotConfig): string {
  return [
    `schema = "${cfg.schema}"`,
    `id = "${cfg.id}"`,
    `name = "${cfg.name}"`,
    `description = "${cfg.description}"`,
    `enabled = ${cfg.enabled}`,
    `tags = [${cfg.tags.map((t) => `"${t}"`).join(", ")}]`,
    "",
    "[execution]",
    `runtime_id = "${cfg.execution.runtime_id ?? "claude-code"}"`,
    `model = "${cfg.execution.model ?? "claude-sonnet-4-5"}"`,
    "",
    "[work_mode]",
    `reactive = ${cfg.work_mode.reactive}`,
    `memory_write_policy = "${cfg.work_mode.memory_write_policy}"`,
    "",
    "[work_mode.heartbeat]",
    `enabled = ${cfg.work_mode.heartbeat.enabled}`,
    `interval_secs = ${cfg.work_mode.heartbeat.interval_secs}`,
    "",
    "[autonomy]",
    `start_workflow = "${cfg.autonomy.start_workflow}"`,
    `steer_workflow = "${cfg.autonomy.steer_workflow}"`,
    `submit_approval = "${cfg.autonomy.submit_approval}"`,
    `propose_workflow_edit = "${cfg.autonomy.propose_workflow_edit}"`,
    `publish_workflow_edit = "${cfg.autonomy.publish_workflow_edit}"`,
    `create_external_group = "${cfg.autonomy.create_external_group}"`,
    `send_external_message = "${cfg.autonomy.send_external_message}"`,
    `delegate_to_bot = "${cfg.autonomy.delegate_to_bot}"`,
    `delete_resources = "${cfg.autonomy.delete_resources}"`,
    "",
    "[remote]",
    `default_target_host = "${cfg.remote?.default_target_host ?? "local"}"`,
    `allowed_hosts = [${(cfg.remote?.allowed_hosts ?? ["local"]).map((h) => `"${h}"`).join(", ")}]`,
    "",
  ].join("\n");
}

function requireBot(botId: string): BotConfig {
  const cfg = mockBots.get(botId);
  if (!cfg) throw new Error(`未找到助手：${botId}`);
  return cfg;
}

const mockBotMessages = new Map<string, BotMessageRecord[]>();
let nextMockBotMsgId = 1;

function appendMockBotMessage(input: Omit<BotMessageRecord, "id" | "created_at">): BotMessageRecord {
  const rec: BotMessageRecord = {
    ...input,
    id: nextMockBotMsgId++,
    created_at: new Date().toISOString(),
  };
  const list = mockBotMessages.get(input.bot_id) ?? [];
  list.push(rec);
  mockBotMessages.set(input.bot_id, list);
  return rec;
}

// 分别为 desktop:main / 外部私聊 / 外部群聊预置三条严格隔离的演示会话，便于核验切换效果
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "desktop:main",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "帮我检查当前待办清单。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "desktop:main",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "桌面端核查完成：当前共有 2 项未闭环行动项，可点击右上角设置调整自主权与例程。",
  metadata_json: JSON.stringify({
    duration_ms: 420,
    thinking: { content: "读取桌面端行动项列表并生成简明汇总。", duration_s: 0.2 },
    work_entries: [
      { entry_kind: "thinking", id: "th-seed-desk", content: "读取桌面端行动项列表并生成简明汇总。", duration_s: 0.2 },
      {
        entry_kind: "text",
        id: "txt-seed-desk",
        content: "桌面端核查完成：当前共有 2 项未闭环行动项，可点击右上角设置调整自主权与例程。",
      },
    ],
  }),
});
appendMockBotMessage({
  bot_id: "helper-review",
  session_scope: "desktop:main",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "有 1 份工作流优化草案已完成静态校验，方便时请帮我审阅确认。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "dm:feishu:ou_demo_user",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "在飞书私聊问一下：今天有哪些待办？",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "dm:feishu:ou_demo_user",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "目前共有 2 项未闭环行动项：飞书测试机器人回调域名放行（P1）与工作流优化草案审阅（P2）。",
  metadata_json: JSON.stringify({
    duration_ms: 480,
    thinking: { content: "检索当前未闭环行动项并简明回复外部私聊。", duration_s: 0.3 },
    work_entries: [
      { entry_kind: "thinking", id: "th-seed-dm", content: "检索当前未闭环行动项并简明回复外部私聊。", duration_s: 0.3 },
      {
        entry_kind: "text",
        id: "txt-seed-dm",
        content: "目前共有 2 项未闭环行动项：飞书测试机器人回调域名放行（P1）与工作流优化草案审阅（P2）。",
      },
    ],
  }),
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "group:feishu:oc_demo_group",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "@ZeroBot 同步一下发布节奏。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "group:feishu:oc_demo_group",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "群聊同步：当前 v8.0 桌面端与 IM 插件均已就绪，待完成联调验收。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "thread:feishu:oc_demo_group:om_thread_01",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "这个话题专门跟踪灰度发布回滚预案。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "thread:feishu:oc_demo_group:om_thread_01",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "收到，已将话题上下文隔离；回滚步骤确认包含插件版本回退与 SQLite 备份校验。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "routine:daily-digest",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "每日进度例程汇总：当前 2 项未闭环行动项，全部飞书长连接账号状态正常。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "room:room-demo-01",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "[群聊 · 发布协同群] @发布协调助手 请同步一下当前待办进度。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-ops",
  session_scope: "room:room-demo-01",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "当前共有 2 项未闭环行动项：飞书测试机器人回调域名放行（P1）、demo-workflow 优化草案审阅（P2）。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-review",
  session_scope: "room:room-demo-01",
  role: "human",
  runtime_id: null,
  model_id: null,
  content: "[群聊 · 发布协同群 · 来自 发布协调助手] 请补充最新校验结论。",
  metadata_json: "{}",
});
appendMockBotMessage({
  bot_id: "helper-review",
  session_scope: "room:room-demo-01",
  role: "assistant",
  runtime_id: "claude-code",
  model_id: "sonnet",
  content: "优化草案已通过 DAG 静态校验，首次通过率预计可从 86% 提升至 93%。",
  metadata_json: "{}",
});

export const mockBotBackend = {
  daemonStatus: async (): Promise<DaemonStatusDto> => ({
    running: mockDaemonRunning,
    pid: mockDaemonRunning ? 48210 : null,
    protocol: 1,
    version: "0.1.0",
    data_dir: "~/.zeroflow",
    endpoint: "~/.zeroflow/daemon.sock",
    started_at: mockDaemonRunning ? mockDaemonStartedAt : null,
    connected_clients: mockDaemonRunning ? 1 : 0,
    bot_count: mockBots.size,
    enabled_bot_count: Array.from(mockBots.values()).filter((b) => b.enabled).length,
    os: "browser-preview",
    arch: "wasm",
  }),

  startDaemonBackground: async (): Promise<DaemonStatusDto> => {
    mockDaemonRunning = true;
    return mockBotBackend.daemonStatus();
  },

  stopDaemon: async (): Promise<void> => {
    mockDaemonRunning = false;
  },

  listBots: async (tag?: string, enabledOnly = false): Promise<BotSummaryRecord[]> =>
    Array.from(mockBots.values())
      .filter((b) => (!enabledOnly || b.enabled) && (!tag || b.tags.includes(tag)))
      .map(toSummary),

  showBot: async (botId: string): Promise<BotDetailView> => toDetail(requireBot(botId)),

  createBot: async (input: CreateBotInput): Promise<BotDetailView> => {
    const id = input.id.trim();
    if (!id) throw new Error("助手 ID 不能为空");
    if (mockBots.has(id)) throw new Error(`助手 ${id} 已存在`);
    const cfg = makeBotConfig({
      id,
      name: input.name.trim() || id,
      description: input.description ?? "",
      avatar: input.avatar ?? null,
      tags: input.tags ?? [],
    });
    if (input.runtime_id) cfg.execution.runtime_id = input.runtime_id;
    if (input.model) cfg.execution.model = input.model;
    if (input.remote) {
      cfg.remote = {
        default_target_host: input.remote.default_target_host?.trim() || "local",
        allowed_hosts: (input.remote.allowed_hosts ?? ["local"])
          .map((s) => s.trim())
          .filter(Boolean),
      };
    }
    mockBots.set(id, cfg);
    mockMemory.set(id, { "SOUL.md": `# ${cfg.name}\n`, "MEMORY.md": "", "HEARTBEAT.md": "" });
    return toDetail(cfg);
  },

  updateBotConfig: async (config: BotConfig): Promise<BotDetailView> => {
    requireBot(config.id);
    const cloned = structuredClone(config);
    mockBots.set(cloned.id, cloned);
    return toDetail(cloned);
  },

  getBotToml: async (botId: string): Promise<BotTomlView> => {
    const cfg = requireBot(botId);
    return {
      bot_id: botId,
      path: `~/.zeroflow/bots/${botId}/bot.toml`,
      content: serializeSimpleToml(cfg),
    };
  },

  updateBotToml: async (botId: string, content: string): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    const idMatch = content.match(/^\s*id\s*=\s*"([^"]+)"/m);
    if (idMatch && idMatch[1] !== botId) {
      throw new Error("bot.toml 中的 id 与当前助手不一致，禁止修改主键 ID");
    }
    const nameMatch = content.match(/^\s*name\s*=\s*"([^"]*)"/m);
    if (nameMatch) cfg.name = nameMatch[1];
    const descMatch = content.match(/^\s*description\s*=\s*"([^"]*)"/m);
    if (descMatch) cfg.description = descMatch[1];
    mockBots.set(botId, cfg);
    return toDetail(cfg);
  },

  patchBot: async (botId: string, key: string, value: string): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    if (key === "execution.runtime_id") cfg.execution.runtime_id = value || null;
    else if (key === "execution.model") cfg.execution.model = value || null;
    else if (key === "name") cfg.name = value;
    else if (key === "description") cfg.description = value;
    mockBots.set(botId, cfg);
    return toDetail(cfg);
  },

  setBotMode: async (botId: string, input: UpdateBotModeInput): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    if (typeof input.reactive === "boolean") cfg.work_mode.reactive = input.reactive;
    if (typeof input.heartbeat_enabled === "boolean") cfg.work_mode.heartbeat.enabled = input.heartbeat_enabled;
    if (typeof input.heartbeat_interval_secs === "number") {
      cfg.work_mode.heartbeat.interval_secs = input.heartbeat_interval_secs;
    }
    if (Array.isArray(input.quiet_hours)) cfg.work_mode.quiet_hours = input.quiet_hours;
    if (typeof input.response_style === "string") cfg.work_mode.response_style = input.response_style;
    mockBots.set(botId, cfg);
    return toDetail(cfg);
  },

  cloneBot: async (srcBotId: string, newBotId: string, newName?: string): Promise<BotDetailView> => {
    const src = requireBot(srcBotId);
    const cloned = structuredClone(src);
    cloned.id = newBotId;
    cloned.name = newName?.trim() || `${src.name} 副本`;
    cloned.workflow_bindings = cloned.workflow_bindings.map((wb, i) => ({
      ...wb,
      id: `wb-${newBotId}-${i}`,
    }));
    mockBots.set(newBotId, cloned);
    mockMemory.set(newBotId, { ...(mockMemory.get(srcBotId) ?? {}) });
    return toDetail(cloned);
  },

  deleteBot: async (botId: string): Promise<void> => {
    mockBots.delete(botId);
    mockMemory.delete(botId);
  },

  setBotEnabled: async (botId: string, enabled: boolean): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    cfg.enabled = enabled;
    return toDetail(cfg);
  },

  bindBotWorkflow: async (botId: string, binding: BotWorkflowBindingConfig): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    cfg.workflow_bindings.push({ ...binding });
    return toDetail(cfg);
  },

  unbindBotWorkflow: async (botId: string, bindingId: string): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    cfg.workflow_bindings = cfg.workflow_bindings.filter((b) => b.id !== bindingId);
    return toDetail(cfg);
  },

  bindBotChannel: async (
    botId: string,
    accountId: string,
    dmPolicy: DmPolicy = "pairing",
    groupPolicy: GroupAccessPolicy = "allowlist",
    _isPrimary = true
  ): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    const trimmed = accountId.trim();
    if (!mockChannels.some((c) => c.id === trimmed)) {
      throw new Error(`未找到全局 IM 账号 \`${trimmed}\`，请先在「设置 → IM 通道」中创建`);
    }
    for (const [otherId, otherCfg] of mockBots.entries()) {
      if (otherId === botId) continue;
      if (otherCfg.channel_bindings.some((c) => c.account_id === trimmed)) {
        throw new Error(
          `IM 账号 \`${trimmed}\` 已被助手「${otherCfg.name}」（${otherId}）绑定，同一个全局 IM 账号不能同时绑定给多个助手`
        );
      }
    }
    cfg.channel_bindings = [
      {
        account_id: trimmed,
        dm_policy: dmPolicy,
        group_policy: groupPolicy,
        require_mention_in_group: true,
        ignore_mention_all: true,
        allowed_chats: [],
        allowed_users: [],
        is_primary: true,
      },
    ];
    return toDetail(cfg);
  },

  unbindBotChannel: async (botId: string, accountId: string): Promise<BotDetailView> => {
    const cfg = requireBot(botId);
    cfg.channel_bindings = cfg.channel_bindings.filter((c) => c.account_id !== accountId);
    return toDetail(cfg);
  },

  listBotMemoryFiles: async (botId: string): Promise<string[]> =>
    Object.keys(mockMemory.get(botId) ?? { "SOUL.md": "", "MEMORY.md": "", "HEARTBEAT.md": "" }),

  readBotMemoryFile: async (botId: string, file: string): Promise<string> =>
    mockMemory.get(botId)?.[file] ?? "",

  writeBotMemoryFile: async (botId: string, file: string, content: string): Promise<void> => {
    const cur = mockMemory.get(botId) ?? {};
    cur[file] = content;
    mockMemory.set(botId, cur);
  },

  chatWithBot: async (req: {
    bot_id: string;
    message: string;
    session_scope?: string;
    profile?: string | null;
    target_host_id?: string | null;
  }): Promise<BotTurnResponse> => {
    const cfg = requireBot(req.bot_id);
    const scope = req.session_scope ?? "desktop:main";
    const rt = cfg.execution.runtime_id ?? "claude-code";
    const model = cfg.execution.model ?? "sonnet";
    const remoteCfg = cfg.remote ?? { default_target_host: "local", allowed_hosts: ["local"] };
    const targetHost =
      req.target_host_id?.trim() || remoteCfg.default_target_host?.trim() || "local";
    const allowed = remoteCfg.allowed_hosts.some((pat) => {
      const p = pat.trim();
      return p === "*" || p === targetHost;
    });
    if (!allowed) {
      const errMsg = `权限拒绝：助手「${cfg.name}」（${cfg.id}）未被授权调度目标主机 \`${targetHost}\`（当前允许范围：${remoteCfg.allowed_hosts.join(", ") || "无"}）`;
      if (scope !== "heartbeat") {
        appendMockBotMessage({
          bot_id: cfg.id,
          session_scope: scope,
          role: "human",
          runtime_id: null,
          model_id: null,
          content: req.message,
          metadata_json: "{}",
        });
        appendMockBotMessage({
          bot_id: cfg.id,
          session_scope: scope,
          role: "system",
          runtime_id: null,
          model_id: null,
          content: `调用失败：${errMsg}`,
          metadata_json: JSON.stringify({ is_error: true }),
        });
      }
      throw new Error(errMsg);
    }
    if (scope !== "heartbeat") {
      appendMockBotMessage({
        bot_id: cfg.id,
        session_scope: scope,
        role: "human",
        runtime_id: null,
        model_id: null,
        content: req.message,
        metadata_json: "{}",
      });
    }
    // 模拟异步思考延迟，便于在预览环境下真实复现跨助手切换与切页隔离
    await new Promise((resolve) => setTimeout(resolve, 650));
    const hostNote =
      targetHost !== "local"
        ? `（本轮已注入目标执行主机 \`${targetHost}\` 与 \`zf ctl --host ${targetHost}\` 上下文）`
        : "";
    const reply = `（预览模式模拟回复）已收到「${req.message}」。${hostNote}当前启用 ${mockActions.filter((a) => a.status !== "done").length} 条待办行动项，可通过右上角设置弹窗调整远程主机权限、自主权与例程。`;
    if (scope !== "heartbeat") {
      const mockMeta = JSON.stringify({
        duration_ms: 650,
        thinking: {
          content: `先检查当前助手「${cfg.name}」绑定的 IM 通道账号与联系人记录，再整理回复。`,
          duration_s: 0.4,
        },
        tool_calls: [
          {
            id: `tc-${nextMockBotMsgId}`,
            kind: "shell",
            title: "Bash",
            target: "zf channel contacts",
            input: JSON.stringify({ command: "zf channel contacts" }),
            status: "done",
            duration_ms: 120,
            output: '{"contacts":[],"approved_pairings":[]}',
          },
        ],
        work_entries: [
          {
            entry_kind: "thinking",
            id: "th-1",
            content: `先检查当前助手「${cfg.name}」绑定的 IM 通道账号与联系人记录，再整理回复。`,
            duration_s: 0.4,
          },
          {
            entry_kind: "tool",
            tool: {
              id: `tc-${nextMockBotMsgId}`,
              kind: "shell",
              title: "Bash",
              target: "zf channel contacts",
              input: JSON.stringify({ command: "zf channel contacts" }),
              status: "done",
              duration_ms: 120,
              output: '{"contacts":[],"approved_pairings":[]}',
            },
          },
          {
            entry_kind: "text",
            id: "txt-1",
            content: reply,
          },
        ],
      });
      appendMockBotMessage({
        bot_id: cfg.id,
        session_scope: scope,
        role: "assistant",
        runtime_id: rt,
        model_id: model,
        content: reply,
        metadata_json: mockMeta,
      });
    }
    return {
      bot_id: cfg.id,
      session_scope: scope,
      runtime_id: rt,
      model,
      reply,
      runtime_session_id: "mock-session-01",
    };
  },

  listBotMessages: async (
    botId: string,
    sessionScope = "desktop:main",
    limit = 200
  ): Promise<BotMessageRecord[]> => {
    const scope = sessionScope.trim() || "desktop:main";
    const list = mockBotMessages.get(botId) ?? [];
    return list.filter((m) => m.session_scope === scope).slice(-Math.max(1, limit));
  },

  listBotSessionScopes: async (botId: string): Promise<BotSessionScopeSummary[]> => {
    const list = (mockBotMessages.get(botId) ?? []).filter(
      (m) => m.session_scope !== "heartbeat"
    );
    const grouped = new Map<string, BotSessionScopeSummary>();
    for (const m of list) {
      const cur = grouped.get(m.session_scope);
      if (cur) {
        cur.message_count += 1;
        if (m.created_at > cur.last_message_at) cur.last_message_at = m.created_at;
      } else {
        let scope_kind: BotSessionScopeSummary["scope_kind"] = "other";
        let channel_kind: string | null = null;
        let external_target_id: string | null = null;
        let display_name: string | null = null;
        if (m.session_scope === "desktop:main" || m.session_scope.startsWith("desktop:")) {
          scope_kind = "desktop";
        } else if (m.session_scope.startsWith("dm:")) {
          scope_kind = "dm";
          const rest = m.session_scope.slice(3);
          const idx = rest.indexOf(":");
          channel_kind = idx >= 0 ? rest.slice(0, idx) || null : rest || null;
          external_target_id = idx >= 0 ? rest.slice(idx + 1) || null : null;
          display_name = "张明";
        } else if (m.session_scope.startsWith("group:")) {
          scope_kind = "group";
          const rest = m.session_scope.slice(6);
          const idx = rest.indexOf(":");
          channel_kind = idx >= 0 ? rest.slice(0, idx) || null : rest || null;
          external_target_id = idx >= 0 ? rest.slice(idx + 1) || null : null;
          display_name = "发布协作群";
        } else if (m.session_scope.startsWith("thread:")) {
          scope_kind = "thread";
          const rest = m.session_scope.slice(7);
          const idx = rest.indexOf(":");
          channel_kind = idx >= 0 ? rest.slice(0, idx) || null : rest || null;
          external_target_id = idx >= 0 ? rest.slice(idx + 1) || null : null;
          display_name = "发布协作群";
        } else if (m.session_scope.startsWith("room:")) {
          scope_kind = "room";
          const roomId = m.session_scope.slice(5).trim();
          external_target_id = roomId || null;
          display_name = mockRooms.get(roomId)?.name ?? "协作群聊";
        } else if (m.session_scope.startsWith("routine:") || m.session_scope.startsWith("event:")) {
          scope_kind = "routine";
          const sep = m.session_scope.indexOf(":");
          external_target_id = sep >= 0 ? m.session_scope.slice(sep + 1) || null : null;
          display_name = external_target_id === "daily-digest" ? "每日进度例程" : external_target_id;
        }
        grouped.set(m.session_scope, {
          session_scope: m.session_scope,
          scope_kind,
          channel_kind,
          external_target_id,
          message_count: 1,
          last_message_at: m.created_at,
          display_name,
        });
      }
    }
    return [...grouped.values()].sort((a, b) => b.last_message_at.localeCompare(a.last_message_at));
  },

  runBotHeartbeat: async (botId: string): Promise<HeartbeatRunResult> => {
    const cfg = requireBot(botId);
    const rt = cfg.execution.runtime_id ?? "claude-code";
    const model = cfg.execution.model ?? "sonnet";
    const output = `自检完成：当前有 ${mockActions.filter((a) => a.status !== "done").length} 项未闭环行动项。`;
    appendMockBotMessage({
      bot_id: cfg.id,
      session_scope: "desktop:main",
      role: "assistant",
      runtime_id: rt,
      model_id: model,
      content: output,
      metadata_json: "{}",
    });
    return {
      bot_id: cfg.id,
      silent: false,
      silence_token: cfg.work_mode.heartbeat.silence_token,
      output,
      runtime_id: rt,
      model,
    };
  },

  listActionItems: async (filter?: {
    status?: ActionItemStatus | null;
    owner_ref?: string | null;
    flow_id?: string | null;
    room_id?: string | null;
    active_only?: boolean;
  }): Promise<ActionItemRecord[]> =>
    mockActions.filter((a) => {
      if (filter?.active_only && (a.status === "done" || a.status === "cancelled")) return false;
      if (filter?.status && a.status !== filter.status) return false;
      if (filter?.owner_ref && a.owner_ref !== filter.owner_ref) return false;
      if (filter?.flow_id && a.linked_flow_id !== filter.flow_id) return false;
      if (filter?.room_id && a.linked_room_id !== filter.room_id) return false;
      return true;
    }),

  addActionItem: async (input: CreateActionItemInput): Promise<ActionItemRecord> => {
    const rec: ActionItemRecord = {
      id: `act-${Date.now().toString(36).slice(-5)}`,
      title: input.title,
      description: input.description ?? "",
      priority: input.priority ?? "p2",
      status: "open",
      owner_kind: input.owner_kind ?? "human",
      owner_ref: input.owner_ref ?? "owner",
      creator_bot_id: input.creator_bot_id ?? null,
      source: input.source ?? "desktop",
      linked_workspace_id: null,
      linked_flow_id: input.linked_flow_id ?? null,
      linked_room_id: input.linked_room_id ?? null,
      linked_external_chat_id: null,
      due_at: input.due_at ?? null,
      next_followup_at: null,
      last_nudged_at: null,
      created_at: nowIso(),
      updated_at: nowIso(),
    };
    mockActions.unshift(rec);
    return rec;
  },

  updateActionItem: async (id: string, status: ActionItemStatus): Promise<ActionItemRecord> => {
    const item = mockActions.find((a) => a.id === id);
    if (!item) throw new Error(`未找到行动项：${id}`);
    item.status = status;
    item.updated_at = nowIso();
    return { ...item };
  },

  doneActionItem: async (id: string): Promise<ActionItemRecord> =>
    mockBotBackend.updateActionItem(id, "done"),

  listChannelPlugins: async (): Promise<ChannelPluginInfo[]> => [
    {
      plugin_id: "zf.channel.feishu",
      kind: "feishu",
      display_name: "飞书 / Lark",
      description: "全双工多机器人通道插件（WebSocket 长连接、交互卡片、真实拉群）",
      loaded: true,
      state: "Active",
      app_id_label: "App ID",
      app_id_placeholder: "cli_xxxxxxxxxx",
      secret_label: "App Secret",
      secret_placeholder: "粘贴飞书 App Secret（ZeroFlow 自动加密托管）",
      regions: [
        { value: "feishu", label: "飞书（中国大陆）" },
        { value: "lark", label: "Lark（国际版）" },
      ],
    },
  ],

  listChannelAccounts: async (): Promise<ChannelAccountRecord[]> =>
    mockChannels.map((c) => {
      let bound_bot_id: string | null = null;
      let bound_bot_name: string | null = null;
      for (const [bid, cfg] of mockBots.entries()) {
        if (cfg.channel_bindings.some((b) => b.account_id === c.id)) {
          bound_bot_id = bid;
          bound_bot_name = cfg.name;
          break;
        }
      }
      return { ...c, bound_bot_id, bound_bot_name };
    }),

  upsertChannelAccount: async (input: UpsertChannelAccountInput): Promise<ChannelAccountRecord> => {
    const existing = mockChannels.find((c) => c.id === input.id);
    const trimmedSecret = input.app_secret?.trim();
    const trimmedRef = input.secret_ref?.trim();
    let resolvedRef = "";
    if (trimmedSecret) {
      resolvedRef = `vault:channel:${input.id}:app_secret`;
    } else if (trimmedRef) {
      resolvedRef = trimmedRef;
    } else if (existing?.secret_ref) {
      resolvedRef = existing.secret_ref;
    } else {
      throw new Error("请填写飞书 App Secret（将由 ZeroFlow 内置保险箱加密保存）");
    }
    const rec: ChannelAccountRecord = {
      id: input.id,
      kind: input.kind ?? "feishu",
      display_name: input.display_name,
      region: input.region ?? "feishu",
      transport: input.transport ?? "websocket",
      app_id: input.app_id,
      secret_ref: resolvedRef,
      bot_external_id: existing?.bot_external_id ?? null,
      enabled: input.enabled ?? true,
      status: existing?.status ?? "disconnected",
      last_error: null,
      updated_at: nowIso(),
    };
    if (existing) Object.assign(existing, rec);
    else mockChannels.push(rec);
    return { ...rec };
  },

  removeChannelAccount: async (accountId: string): Promise<void> => {
    const idx = mockChannels.findIndex((c) => c.id === accountId);
    if (idx >= 0) mockChannels.splice(idx, 1);
  },

  testChannelAccount: async (accountId: string): Promise<ChannelAccountRecord> => {
    const acc = mockChannels.find((c) => c.id === accountId);
    if (!acc) throw new Error(`未找到通道账号：${accountId}`);
    acc.last_error = null;
    acc.updated_at = nowIso();
    return { ...acc };
  },

  connectChannelAccount: async (accountId: string): Promise<ChannelAccountRecord> => {
    const acc = mockChannels.find((c) => c.id === accountId);
    if (!acc) throw new Error(`未找到通道账号：${accountId}`);
    acc.status = "connected";
    acc.updated_at = nowIso();
    return { ...acc };
  },

  disconnectChannelAccount: async (accountId: string): Promise<void> => {
    const acc = mockChannels.find((c) => c.id === accountId);
    if (acc) {
      acc.status = "disconnected";
      acc.updated_at = nowIso();
    }
  },

  listChannelPairings: async (pendingOnly = false): Promise<ChannelPairingRecord[]> =>
    mockPairings.filter((p) => !pendingOnly || p.status === "pending").map((p) => ({ ...p })),

  approveChannelPairing: async (code: string): Promise<ChannelPairingRecord> => {
    const p = mockPairings.find((x) => x.code === code);
    if (!p) throw new Error(`未找到配对码：${code}`);
    p.status = "approved";
    return { ...p };
  },

  rejectChannelPairing: async (code: string): Promise<ChannelPairingRecord> => {
    const p = mockPairings.find((x) => x.code === code);
    if (!p) throw new Error(`未找到配对码：${code}`);
    p.status = "rejected";
    return { ...p };
  },

  listChannelContacts: async (
    accountId?: string | null,
    limit = 50
  ): Promise<ChannelContactRecord[]> => {
    const filtered = accountId
      ? mockChannelContacts.filter((c) => c.account_id === accountId)
      : mockChannelContacts;
    return filtered.slice(0, Math.max(1, limit)).map((c) => ({ ...c }));
  },

  listRooms: async (includeArchived = false): Promise<CollaborationRoomRecord[]> =>
    Array.from(mockRooms.values()).filter((r) => includeArchived || !r.archived),

  showRoom: async (roomId: string): Promise<RoomDetailView> => {
    const room = mockRooms.get(roomId);
    if (!room) throw new Error(`未找到群聊：${roomId}`);
    return {
      room: structuredClone(room),
      members: (mockRoomMembers.get(roomId) ?? []).map((m) => ({ ...m })),
      recent_messages: (mockRoomMessages.get(roomId) ?? []).map((m) => ({ ...m })),
      active_actions: mockActions.filter((a) => a.linked_room_id === roomId && a.status !== "done"),
    };
  },

  createRoom: async (input: CreateRoomInput): Promise<RoomDetailView> => {
    const id = `room-${Date.now().toString(36).slice(-5)}`;
    const room: CollaborationRoomRecord = {
      id,
      name: input.name,
      topic: input.topic ?? "",
      blackboard: {
        goal: input.goal ?? "",
        linked_workspace_id: input.linked_workspace_id ?? null,
        linked_flow_ids: input.linked_flow_id ? [input.linked_flow_id] : [],
        notes: [],
      },
      primary_bot_id: input.primary_bot_id ?? input.bot_ids[0] ?? null,
      external_channel_kind: input.external_account_id ? "feishu" : null,
      external_account_id: input.external_account_id ?? null,
      external_chat_id: input.external_account_id ? `oc_mock_${id}` : null,
      max_bot_hops: input.max_bot_hops ?? 3,
      archived: false,
      created_at: nowIso(),
      avatar: input.avatar?.trim() || null,
    };
    mockRooms.set(id, room);
    mockRoomMembers.set(id, [
      { room_id: id, member_kind: "human", member_id: "owner", display_name: "我", external_id: null, bound_account_id: null, joined_at: nowIso() },
      ...input.bot_ids.map((b) => {
        const localCfg = mockBots.get(b);
        const sep = b.indexOf("::");
        const fallbackName = sep > 0 ? `${b.slice(sep + 2)}@${b.slice(0, sep)}` : b;
        return {
          room_id: id,
          member_kind: "bot",
          member_id: b,
          display_name: input.bot_display_names?.[b] ?? localCfg?.name ?? fallbackName,
          external_id: null,
          bound_account_id: null,
          joined_at: nowIso(),
        };
      }),
    ]);
    mockRoomMessages.set(id, []);
    return mockBotBackend.showRoom(id);
  },

  inviteRoomMembers: async (
    roomId: string,
    botIds: string[],
    memberIds: string[],
    botDisplayNames?: Record<string, string>
  ): Promise<RoomDetailView> => {
    const list = mockRoomMembers.get(roomId) ?? [];
    for (const b of botIds) {
      if (!list.some((m) => m.member_kind === "bot" && m.member_id === b)) {
        const localCfg = mockBots.get(b);
        const sep = b.indexOf("::");
        const fallbackName = sep > 0 ? `${b.slice(sep + 2)}@${b.slice(0, sep)}` : b;
        list.push({
          room_id: roomId,
          member_kind: "bot",
          member_id: b,
          display_name: botDisplayNames?.[b] ?? localCfg?.name ?? fallbackName,
          external_id: null,
          bound_account_id: null,
          joined_at: nowIso(),
        });
      }
    }
    for (const h of memberIds) {
      if (!list.some((m) => m.member_kind === "human" && m.member_id === h)) {
        list.push({ room_id: roomId, member_kind: "human", member_id: h, external_id: null, bound_account_id: null, joined_at: nowIso() });
      }
    }
    mockRoomMembers.set(roomId, list);
    return mockBotBackend.showRoom(roomId);
  },

  kickRoomMembers: async (roomId: string, botIds: string[], memberIds: string[]): Promise<RoomDetailView> => {
    const list = mockRoomMembers.get(roomId) ?? [];
    mockRoomMembers.set(
      roomId,
      list.filter(
        (m) =>
          !(m.member_kind === "bot" && botIds.includes(m.member_id)) &&
          !(m.member_kind === "human" && memberIds.includes(m.member_id))
      )
    );
    return mockBotBackend.showRoom(roomId);
  },

  bindRoomExternal: async (roomId: string, accountId: string, externalChatId: string): Promise<RoomDetailView> => {
    const room = mockRooms.get(roomId);
    if (!room) throw new Error(`未找到群聊：${roomId}`);
    room.external_channel_kind = "feishu";
    room.external_account_id = accountId;
    room.external_chat_id = externalChatId;
    return mockBotBackend.showRoom(roomId);
  },

  sendRoomMessage: async (
    roomId: string,
    text: string,
    options?: {
      senderKind?: string;
      senderId?: string;
      triggerBots?: boolean;
      asyncBots?: boolean;
    }
  ): Promise<RoomSendResult> => {
    const msgs = mockRoomMessages.get(roomId) ?? [];
    const members = mockRoomMembers.get(roomId) ?? [];
    const botMembers = members.filter((m) => m.member_kind === "bot");
    const matched = botMembers.find((m) => {
      const cfg = mockBots.get(m.member_id);
      return (
        text.includes(`@${m.member_id}`) ||
        (cfg?.name && text.includes(`@${cfg.name}`)) ||
        (m.display_name && text.includes(`@${m.display_name}`))
      );
    });
    const targetBot = options?.triggerBots === false ? undefined : matched ?? botMembers[0];
    const targetBotName = targetBot
      ? mockBots.get(targetBot.member_id)?.name ?? targetBot.display_name ?? targetBot.member_id
      : "";

    const initialReactions: RoomMessageReaction[] = targetBot
      ? [
          {
            emoji: "👀",
            actor_kind: "bot",
            actor_id: targetBot.member_id,
            actor_name: targetBotName,
            status: "working",
            created_at: nowIso(),
          },
        ]
      : [];

    const posted: RoomMessageRecord = {
      id: `msg-${Date.now().toString(36).slice(-5)}`,
      room_id: roomId,
      sender_kind: options?.senderKind ?? "human",
      sender_id: options?.senderId ?? "owner",
      external_message_id: null,
      reply_to_id: null,
      hop_depth: 0,
      content: text,
      reactions: initialReactions,
      card_state_json: null,
      created_at: nowIso(),
    };
    msgs.push(posted);
    mockRoomMessages.set(roomId, msgs);
    emitPreviewEvent("zeroflow://room-messages-updated", {
      room_id: roomId,
      message_id: posted.id,
      sender_kind: posted.sender_kind,
      sender_id: posted.sender_id,
      content_preview: text.slice(0, 80),
      created_at: posted.created_at,
    });

    if (!targetBot) {
      return { posted, bot_replies: [] };
    }

    const targetIsRemote = Boolean(targetBot && targetBot.member_id.includes("::"));
    const roomName = mockRooms.get(roomId)?.name ?? "协作群聊";
    const remoteHostLabel = targetIsRemote && targetBot ? targetBot.member_id.split("::")[0] : "";
    const fullReplyText = targetIsRemote
      ? `@主人 （经由 ${remoteHostLabel} 远端模拟回复）已收到你的消息：「${text}」。远端服务状态正常。`
      : `@主人 已收到你的消息：「${text}」。我正在核对相关状态与待办事项，如有需要你确认的细节会第一时间同步。`;
    const chunks = targetIsRemote
      ? [
          `@主人 （经由 ${remoteHostLabel} 远端模拟回复）`,
          `已收到你的消息：「${text}」。远端服务状态正常。`,
        ]
      : [
          `@主人 已收到你的消息：「${text}」。`,
          "我正在核对相关状态与待办事项，",
          "如有需要你确认的细节会第一时间同步。",
        ];
    const finalizeBotReply = (): RoomMessageRecord => {
      const currentMsgs = mockRoomMessages.get(roomId) ?? [];
      const targetPosted = currentMsgs.find((m) => m.id === posted.id);
      if (targetPosted) {
        targetPosted.reactions = [
          {
            emoji: "✅",
            actor_kind: "bot",
            actor_id: targetBot.member_id,
            actor_name: targetBotName,
            status: "done",
            created_at: nowIso(),
          },
        ];
      }
      const reply: RoomMessageRecord = {
        id: `msg-${Date.now().toString(36).slice(-5)}-r`,
        room_id: roomId,
        sender_kind: "bot",
        sender_id: targetBot.member_id,
        external_message_id: null,
        reply_to_id: posted.id,
        hop_depth: 0,
        content: fullReplyText,
        mentions: [{ kind: "human", id: "owner", display_name: "我" }],
        card_state_json: null,
        created_at: nowIso(),
      };
      currentMsgs.push(reply);
      mockRoomMessages.set(roomId, currentMsgs);
      if (!targetIsRemote) {
        appendMockBotMessage({
          bot_id: targetBot.member_id,
          session_scope: `room:${roomId}`,
          role: "assistant",
          runtime_id: "claude-code",
          model_id: "sonnet",
          content: fullReplyText,
          metadata_json: "{}",
        });
      }
      return reply;
    };

    if (options?.asyncBots) {
      // 模拟群聊异步流式输出与成员会话线程实时同步（👀 -> 思考 -> 分段流式输出 -> ✅）
      if (!targetIsRemote) {
        appendMockBotMessage({
          bot_id: targetBot.member_id,
          session_scope: `room:${roomId}`,
          role: "human",
          runtime_id: null,
          model_id: null,
          content: `[群聊 · ${roomName}] ${text}`,
          metadata_json: "{}",
        });
      }
      // 支持通过 __test_error__ 在浏览器预览模式下验证超时出错同步与红色警告框
      if (text.includes("__test_error__")) {
        window.setTimeout(() => {
          emitPreviewEvent("zeroflow://room-stream-delta", {
            room_id: roomId,
            bot_id: targetBot.member_id,
            bot_name: targetBotName,
            reply_to_id: posted.id,
            phase: "error",
            delta: "",
            status_text: "Bot 推理超时（600s）",
          });
          const currentMsgs = mockRoomMessages.get(roomId) ?? [];
          const targetPosted = currentMsgs.find((m) => m.id === posted.id);
          if (targetPosted) {
            targetPosted.reactions = [
              {
                emoji: "⚠️",
                actor_kind: "bot",
                actor_id: targetBot.member_id,
                actor_name: targetBotName,
                status: "error",
                created_at: nowIso(),
              },
            ];
          }
          const errMsg: RoomMessageRecord = {
            id: `msg-${Date.now().toString(36).slice(-5)}-err`,
            room_id: roomId,
            sender_kind: "system",
            sender_id: "error",
            external_message_id: null,
            reply_to_id: posted.id,
            hop_depth: 0,
            content: `「${targetBotName}」调用失败：Bot 推理超时（600s）`,
            mentions: [],
            reactions: [],
            card_state_json: JSON.stringify({
              kind: "error",
              bot_id: targetBot.member_id,
              bot_name: targetBotName,
            }),
            created_at: nowIso(),
          };
          currentMsgs.push(errMsg);
          mockRoomMessages.set(roomId, currentMsgs);
          appendMockBotMessage({
            bot_id: targetBot.member_id,
            session_scope: `room:${roomId}`,
            role: "system",
            runtime_id: "claude-code",
            model_id: "sonnet",
            content: "调用失败：Bot 推理超时（600s）",
            metadata_json: JSON.stringify({ is_error: true }),
          });
          emitPreviewEvent("zeroflow://room-messages-updated", {
            room_id: roomId,
            message_id: errMsg.id,
            sender_kind: "system",
            sender_id: "error",
            content_preview: errMsg.content.slice(0, 80),
            created_at: errMsg.created_at,
          });
          emitPreviewEvent("zeroflow://bot-messages-updated", {
            bot_id: targetBot.member_id,
            session_scope: `room:${roomId}`,
          });
        }, 260);
        return { posted, bot_replies: [] };
      }
      window.setTimeout(() => {
        emitPreviewEvent("zeroflow://bot-messages-updated", {
          bot_id: targetBot.member_id,
          session_scope: `room:${roomId}`,
        });
        emitPreviewEvent("zeroflow://room-stream-delta", {
          room_id: roomId,
          bot_id: targetBot.member_id,
          bot_name: targetBotName,
          reply_to_id: posted.id,
          phase: "thinking",
          delta: "",
          status_text: "正在分析群聊上下文…",
        });
      }, 120);
      chunks.forEach((chunk, idx) => {
        window.setTimeout(() => {
          emitPreviewEvent("zeroflow://room-stream-delta", {
            room_id: roomId,
            bot_id: targetBot.member_id,
            bot_name: targetBotName,
            reply_to_id: posted.id,
            phase: "delta",
            delta: chunk,
            status_text: "",
          });
        }, 420 + idx * 240);
      });
      window.setTimeout(() => {
        const reply = finalizeBotReply();
        emitPreviewEvent("zeroflow://room-stream-delta", {
          room_id: roomId,
          bot_id: targetBot.member_id,
          bot_name: targetBotName,
          reply_to_id: posted.id,
          phase: "done",
          delta: "",
          status_text: "",
        });
        emitPreviewEvent("zeroflow://room-messages-updated", {
          room_id: roomId,
          message_id: reply.id,
          sender_kind: "bot",
          sender_id: targetBot.member_id,
          mentions_owner: true,
          mentions: reply.mentions,
          content_preview: reply.content.slice(0, 80),
          created_at: reply.created_at,
        });
        emitPreviewEvent("zeroflow://room-messages-updated", {
          room_id: roomId,
          message_id: posted.id,
          reaction_only: true,
        });
        emitPreviewEvent("zeroflow://bot-messages-updated", {
          bot_id: targetBot.member_id,
          session_scope: `room:${roomId}`,
        });
      }, 1220);

      return { posted, bot_replies: [] };
    }

    appendMockBotMessage({
      bot_id: targetBot.member_id,
      session_scope: `room:${roomId}`,
      role: "human",
      runtime_id: null,
      model_id: null,
      content: `[群聊 · ${roomName}] ${text}`,
      metadata_json: "{}",
    });
    const reply = finalizeBotReply();
    return { posted, bot_replies: [reply] };
  },

  delegateRoomBot: async (
    roomId: string,
    fromBotId: string,
    targetBotId: string,
    brief: string,
    currentHopDepth = 0
  ): Promise<RoomDelegateResult> => {
    const msgs = mockRoomMessages.get(roomId) ?? [];
    const reply: RoomMessageRecord = {
      id: `msg-del-${Date.now().toString(36).slice(-5)}`,
      room_id: roomId,
      sender_kind: "bot",
      sender_id: targetBotId,
      external_message_id: null,
      reply_to_id: null,
      hop_depth: currentHopDepth + 1,
      content: `（预览模拟委托回复，来自 ${fromBotId} → ${targetBotId}）已处理：${brief}`,
      card_state_json: null,
      created_at: nowIso(),
    };
    msgs.push(reply);
    mockRoomMessages.set(roomId, msgs);
    return {
      room_id: roomId,
      from_bot_id: fromBotId,
      target_bot_id: targetBotId,
      hop_depth: currentHopDepth + 1,
      reply_message: reply,
    };
  },

  listRoomMessages: async (roomId: string, limit = 50): Promise<RoomMessageRecord[]> =>
    (mockRoomMessages.get(roomId) ?? []).slice(-limit),

  archiveRoom: async (roomId: string): Promise<CollaborationRoomRecord> => {
    const room = mockRooms.get(roomId);
    if (!room) throw new Error(`未找到群聊：${roomId}`);
    room.archived = true;
    return { ...room };
  },

  setRoomAvatar: async (roomId: string, avatar: string | null): Promise<RoomDetailView> => {
    const room = mockRooms.get(roomId);
    if (!room) throw new Error(`未找到群聊：${roomId}`);
    room.avatar = avatar?.trim() || null;
    return mockBotBackend.showRoom(roomId);
  },

  updateRoomBlackboard: async (
    roomId: string,
    blackboard: RoomBlackboard
  ): Promise<RoomDetailView> => {
    const room = mockRooms.get(roomId);
    if (!room) throw new Error(`未找到群聊：${roomId}`);
    room.blackboard = structuredClone(blackboard);
    return mockBotBackend.showRoom(roomId);
  },

  installDaemonService: async (dryRun = false): Promise<DaemonServiceInstallDto> => ({
    platform: "macos",
    service_name: "io.zeroflow.daemon",
    config_path: "~/Library/LaunchAgents/io.zeroflow.daemon.plist",
    installed: !dryRun,
    dry_run: dryRun,
    message: dryRun
      ? "预览 macOS launchd 服务配置（浏览器预览模式）"
      : "已模拟安装开机自启服务 io.zeroflow.daemon",
    rendered_config: `<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0">\n  <dict>\n    <key>Label</key>\n    <string>io.zeroflow.daemon</string>\n    <key>RunAtLoad</key><true/>\n    <key>KeepAlive</key><true/>\n  </dict>\n</plist>`,
  }),

  uninstallDaemonService: async (dryRun = false): Promise<DaemonServiceInstallDto> => ({
    platform: "macos",
    service_name: "io.zeroflow.daemon",
    config_path: "~/Library/LaunchAgents/io.zeroflow.daemon.plist",
    installed: false,
    dry_run: dryRun,
    message: dryRun
      ? "预览卸载 macOS launchd 服务（浏览器预览模式）"
      : "已模拟卸载开机自启服务 io.zeroflow.daemon",
    rendered_config: null,
  }),

  optimizeWorkflowWithBot: async (params: {
    botId: string;
    workflowId: string;
    instruction?: string | null;
  }): Promise<WorkflowOptimizationReportDto> => ({
    bot_id: params.botId,
    workflow_id: params.workflowId,
    audit_first_pass_rate: 0.86,
    audit_total_runs: 14,
    top_incident_count: 2,
    open_rsi_proposals: 1,
    summary: `基于近 14 次运行数据（首次通过率 86%），建议为 ${params.workflowId} 补充自动重试与门禁摘要检查。`,
    engine_used: "preview-mock",
    changes: ["增加节点超时自愈策略", "补充验收摘要检查项"],
    warnings: [],
    validation_ok: true,
    validation_errors: [],
    proposed_yaml: `name: ${params.workflowId}\nversion: "1.1"\nresilience:\n  max_retries: 2\n`,
  }),

  listBotAuditLogs: async (botId: string, limit = 30): Promise<BotAuditLogRecord[]> =>
    mockAuditLogs.filter((l) => l.bot_id === botId).slice(0, limit),
};

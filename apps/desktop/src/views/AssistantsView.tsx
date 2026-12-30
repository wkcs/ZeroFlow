import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bot,
  HeartPulse,
  Plus,
  ServerCog,
  Settings2,
  Users,
} from "lucide-react";
import { api } from "../api";
import { AssistantConfigModal } from "../components/assistants/AssistantConfigModal";
import { BOT_AVATAR_PRESETS, BotAvatar } from "../components/assistants/BotAvatar";
import { RoomChatStage } from "../components/assistants/RoomChatStage";
import { RoomInfoDrawer } from "../components/assistants/RoomInfoDrawer";
import { ChatComposer } from "../components/chat/ChatComposer";
import { MessagesTimeline } from "../components/chat/MessagesTimeline";
import type { ChatAttachment, LiveStreamingTurn } from "../components/chat/chatTypes";
import {
  Button,
  DropdownMenu,
  EmptyState,
  Field,
  Input,
  Modal,
  Popover,
  Select,
  Textarea,
  TitlebarPortal,
  toast,
} from "../components/ui";
import type {
  ActionItemRecord,
  BotAuditLogRecord,
  BotDetailView,
  BotSummaryRecord,
  ChannelAccountRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  DaemonServiceInstallDto,
  DaemonStatusDto,
  RoomDetailView,
  RuntimeView,
  TranscriptItemRecord,
} from "../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";

interface Props {
  runtimeConfigs: RuntimeView[];
}

type SelectionKind = "bot" | "room";
type ListFilterKind = "all" | "bot" | "room";

const EFFORT_OPTIONS_FALLBACK = ["low", "medium", "high"];

/**
 * ZeroFlow v8.0「助手与群聊」极简两栏 IM 工作台：
 * - 左栏：微信 / 飞书式清爽会话列表（圆角头像、飞书在线小绿点、模型/目标副标题）；
 * - 1v1 助手对话：直接复用 ZeroFlow 原生 MessagesTimeline 与 ChatComposer（可实时切换运行时 / 模型 / 推理强度）；
 * - 协作群聊：采用 RoomChatStage（仅显示最终消息，省略工具轨迹）；
 * - 所有低频配置收进按需展开的右侧设置抽屉（AssistantSettingsDrawer / RoomInfoDrawer）。
 */
export function AssistantsView({ runtimeConfigs }: Props) {
  const [daemon, setDaemon] = useState<DaemonStatusDto | null>(null);
  const [daemonBusy, setDaemonBusy] = useState(false);
  const [daemonPopOpen, setDaemonPopOpen] = useState(false);
  const daemonTriggerRef = useRef<HTMLButtonElement | null>(null);

  const [bots, setBots] = useState<BotSummaryRecord[]>([]);
  const [rooms, setRooms] = useState<CollaborationRoomRecord[]>([]);
  const [channelPlugins, setChannelPlugins] = useState<ChannelPluginInfo[]>([]);
  const [channelAccounts, setChannelAccounts] = useState<ChannelAccountRecord[]>([]);

  const [selectionKind, setSelectionKind] = useState<SelectionKind>("bot");
  const [selectedBotId, setSelectedBotId] = useState<string | null>(null);
  const [selectedRoomId, setSelectedRoomId] = useState<string | null>(null);
  const [detail, setDetail] = useState<BotDetailView | null>(null);
  const [roomDetail, setRoomDetail] = useState<RoomDetailView | null>(null);
  const [actions, setActions] = useState<ActionItemRecord[]>([]);
  const [auditLogs, setAuditLogs] = useState<BotAuditLogRecord[]>([]);

  const [searchQuery, setSearchQuery] = useState("");
  const [listFilter, setListFilter] = useState<ListFilterKind>("all");
  const [drawerOpen, setDrawerOpen] = useState(false);

  // 1v1 对话时间线（按 bot_id 缓存标准 TranscriptItemRecord，复用 MessagesTimeline）
  const [transcriptsByBot, setTranscriptsByBot] = useState<
    Record<string, TranscriptItemRecord[]>
  >({});
  const nextMsgIdRef = useRef(1);
  const [sending, setSending] = useState(false);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);

  // 群聊输入草稿
  const [roomDraft, setRoomDraft] = useState("");

  // 新建助手弹窗（支持直接选择运行时、模型与推理强度）
  const [createOpen, setCreateOpen] = useState(false);
  const [newId, setNewId] = useState("");
  const [newName, setNewName] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newTags, setNewTags] = useState("");
  const [newAvatar, setNewAvatar] = useState("preset:hoodie");
  const [newRuntime, setNewRuntime] = useState("");
  const [newModel, setNewModel] = useState("");
  const [newEffort, setNewEffort] = useState("");

  // 新建协作群聊 / 拉飞书群弹窗
  const [createRoomOpen, setCreateRoomOpen] = useState(false);
  const [newRoomName, setNewRoomName] = useState("");
  const [newRoomGoal, setNewRoomGoal] = useState("");
  const [newRoomFlowId, setNewRoomFlowId] = useState("");
  const [newRoomBots, setNewRoomBots] = useState<string[]>([]);
  const [newRoomMembers, setNewRoomMembers] = useState("");
  const [newRoomExtAcc, setNewRoomExtAcc] = useState("");
  const [newRoomMaxHops, setNewRoomMaxHops] = useState("3");

  // bot.toml 原文编辑 Modal
  const [tomlModalOpen, setTomlModalOpen] = useState(false);
  const [tomlPath, setTomlPath] = useState("");
  const [tomlDraft, setTomlDraft] = useState("");
  const [tomlError, setTomlError] = useState<string | null>(null);
  const [tomlSaving, setTomlSaving] = useState(false);

  // Daemon 开机自启服务 Modal
  const [serviceModalOpen, setServiceModalOpen] = useState(false);
  const [serviceBusy, setServiceBusy] = useState(false);
  const [serviceInfo, setServiceInfo] = useState<DaemonServiceInstallDto | null>(null);

  const loadList = useCallback(async () => {
    try {
      const [ds, botList, roomList, plugs, accs] = await Promise.all([
        api.daemonStatus(),
        api.listBots(),
        api.listRooms(false),
        api.listChannelPlugins(),
        api.listChannelAccounts(),
      ]);
      setDaemon(ds);
      setBots(botList);
      setRooms(roomList);
      setChannelPlugins(plugs);
      setChannelAccounts(accs);
      setSelectedBotId((prev) => {
        if (prev && botList.some((b) => b.id === prev)) return prev;
        return botList[0]?.id ?? null;
      });
      setSelectedRoomId((prev) => {
        if (prev && roomList.some((r) => r.id === prev)) return prev;
        return roomList[0]?.id ?? null;
      });
    } catch (e) {
      toast.err(`加载助手与群聊列表失败：${String(e)}`);
    }
  }, []);

  const loadBotDetail = useCallback(async (botId: string) => {
    try {
      const [d, acts, logs] = await Promise.all([
        api.showBot(botId),
        api.listActionItems({ active_only: false }),
        api.listBotAuditLogs(botId, 30),
      ]);
      setDetail(d);
      setActions(acts);
      setAuditLogs(logs);
    } catch (e) {
      toast.err(`读取助手详情失败：${String(e)}`);
    }
  }, []);

  const loadRoomDetail = useCallback(async (roomId: string) => {
    try {
      const d = await api.showRoom(roomId);
      setRoomDetail(d);
    } catch (e) {
      toast.err(`读取群聊详情失败：${String(e)}`);
    }
  }, []);

  const refreshActions = useCallback(async () => {
    try {
      setActions(await api.listActionItems({ active_only: false }));
    } catch {
      // 忽略次要刷新异常
    }
  }, []);

  const refreshAudit = useCallback(async () => {
    if (!detail) return;
    try {
      setAuditLogs(await api.listBotAuditLogs(detail.config.id, 30));
    } catch {
      // 忽略次要刷新异常
    }
  }, [detail]);

  useEffect(() => {
    void loadList();
  }, [loadList]);

  useEffect(() => {
    if (selectionKind === "bot" && selectedBotId) {
      void loadBotDetail(selectedBotId);
    } else if (selectionKind === "bot") {
      setDetail(null);
    }
  }, [selectionKind, selectedBotId, loadBotDetail]);

  useEffect(() => {
    if (selectionKind === "room" && selectedRoomId) {
      void loadRoomDetail(selectedRoomId);
    } else if (selectionKind === "room") {
      setRoomDetail(null);
    }
  }, [selectionKind, selectedRoomId, loadRoomDetail]);

  // 汇总每个助手的飞书在线状态（用于头像绿点）
  const onlineBotIds = useMemo(() => {
    const connectedAccIds = new Set(
      channelAccounts.filter((a) => a.status === "connected").map((a) => a.id)
    );
    const set = new Set<string>();
    if (detail && detail.config.channel_bindings.some((cb) => connectedAccIds.has(cb.account_id))) {
      set.add(detail.config.id);
    }
    return set;
  }, [channelAccounts, detail]);

  const filteredBots = useMemo(() => {
    if (listFilter === "room") return [];
    const q = searchQuery.trim().toLowerCase();
    if (!q) return bots;
    return bots.filter(
      (b) =>
        b.name.toLowerCase().includes(q) ||
        b.id.toLowerCase().includes(q) ||
        b.tags.some((t) => t.toLowerCase().includes(q))
    );
  }, [bots, searchQuery, listFilter]);

  const filteredRooms = useMemo(() => {
    if (listFilter === "bot") return [];
    const q = searchQuery.trim().toLowerCase();
    if (!q) return rooms;
    return rooms.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.id.toLowerCase().includes(q) ||
        r.blackboard.goal.toLowerCase().includes(q)
    );
  }, [rooms, searchQuery, listFilter]);

  // 计算当前选中助手给 ChatComposer 使用的运行时 / 模型 / 推理强度
  const effectiveRuntimeId = useMemo(() => {
    const configured = detail?.config.execution.runtime_id?.trim() ?? "";
    if (configured && runtimeConfigs.some((r) => r.runtime_id === configured)) {
      return configured;
    }
    return runtimeConfigs.find((r) => r.enabled)?.runtime_id ?? runtimeConfigs[0]?.runtime_id ?? "";
  }, [detail?.config.execution.runtime_id, runtimeConfigs]);

  const effectiveRuntimeObj = useMemo(
    () => runtimeConfigs.find((r) => r.runtime_id === effectiveRuntimeId) ?? null,
    [runtimeConfigs, effectiveRuntimeId]
  );

  const effectiveModelId = useMemo(() => {
    const configured = detail?.config.execution.model?.trim() ?? "";
    if (configured) return configured;
    return (
      effectiveRuntimeObj?.default_model ??
      effectiveRuntimeObj?.scan?.models?.[0]?.id ??
      ""
    );
  }, [detail?.config.execution.model, effectiveRuntimeObj]);

  const effectiveEffort = useMemo(() => {
    const configured = detail?.config.execution.reasoning_effort?.trim() ?? "";
    if (configured) return configured;
    const modelObj = effectiveRuntimeObj?.scan?.models?.find((m) => m.id === effectiveModelId);
    return (
      modelObj?.default_reasoning_effort ??
      effectiveRuntimeObj?.default_reasoning_effort ??
      ""
    );
  }, [detail?.config.execution.reasoning_effort, effectiveRuntimeObj, effectiveModelId]);

  // 顶栏副标题友好展示信息（禁止裸露原始 ID）
  const activeRuntimeLabel = effectiveRuntimeId
    ? resolveRuntimeDisplayName(runtimeConfigs, effectiveRuntimeId)
    : "";
  const activeModelInfo = effectiveModelId
    ? resolveModelDisplayInfo(runtimeConfigs, effectiveRuntimeId, effectiveModelId)
    : null;

  // 新建助手弹窗内的联动选项
  const createRtObj = useMemo(
    () => runtimeConfigs.find((r) => r.runtime_id === newRuntime) ?? null,
    [runtimeConfigs, newRuntime]
  );
  const createModelOptions = useMemo(
    () => [
      { value: "", label: "跟随运行时默认模型" },
      ...(createRtObj?.scan?.models ?? []).map((m) => ({
        value: m.id,
        label: resolveModelDisplayInfo(runtimeConfigs, createRtObj?.runtime_id, m.id).label,
      })),
    ],
    [createRtObj, runtimeConfigs]
  );
  const createEffortOptions = useMemo(() => {
    const matched = createRtObj?.scan?.models?.find((m) => m.id === newModel);
    const list =
      matched?.supported_reasoning_efforts && matched.supported_reasoning_efforts.length > 0
        ? matched.supported_reasoning_efforts
        : EFFORT_OPTIONS_FALLBACK;
    return [
      { value: "", label: "跟随默认推理强度" },
      ...list.map((eff) => ({ value: eff, label: eff })),
    ];
  }, [createRtObj, newModel]);

  const activeBotTranscript = useMemo(
    () => (detail ? transcriptsByBot[detail.config.id] ?? [] : []),
    [detail, transcriptsByBot]
  );

  const appendTranscriptItem = useCallback(
    (botId: string, item: Omit<TranscriptItemRecord, "id">) => {
      const id = nextMsgIdRef.current++;
      const full: TranscriptItemRecord = { id, ...item };
      setTranscriptsByBot((prev) => ({
        ...prev,
        [botId]: [...(prev[botId] ?? []), full],
      }));
    },
    []
  );

  // 通过 ChatComposer 实时切换运行时 / 模型 / 推理强度
  const handleComposerSelectModel = async (
    runtimeId: string,
    modelId: string,
    defaultEffort?: string
  ) => {
    if (!detail) return;
    try {
      const updated = await api.updateBotConfig({
        ...detail.config,
        execution: {
          ...detail.config.execution,
          runtime_id: runtimeId || null,
          model: modelId || null,
          reasoning_effort: defaultEffort || null,
        },
      });
      setDetail(updated);
      await loadList();
    } catch (e) {
      toast.err(`切换模型失败：${String(e)}`);
    }
  };

  const handleComposerSelectEffort = async (effort: string) => {
    if (!detail) return;
    try {
      const updated = await api.updateBotConfig({
        ...detail.config,
        execution: {
          ...detail.config.execution,
          reasoning_effort: effort || null,
        },
      });
      setDetail(updated);
    } catch (e) {
      toast.err(`切换推理强度失败：${String(e)}`);
    }
  };

  const handleSendBotChat = async (payload: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => {
    const text = payload.text.trim();
    if (!detail || !text || sending) return;
    const botId = detail.config.id;
    const now = new Date().toISOString();

    appendTranscriptItem(botId, {
      flow_id: `bot:${botId}`,
      channel: "plain",
      node_key: null,
      attempt: 1,
      role: "human",
      runtime_id: null,
      model_id: null,
      content: text,
      metadata_json: "{}",
      created_at: now,
    });

    setSending(true);
    setLiveTurn({
      runtime_id: effectiveRuntimeId || "default",
      model_id: effectiveModelId || null,
      startedAt: Date.now(),
      thinking: "",
      thinkingStartedAt: null,
      thinkingDoneAt: null,
      tool_calls: [],
      child_nodes: [],
      work_entries: [],
      content: "",
      statusText: "正在思考…",
      warnings: [],
    });

    try {
      const resp = await api.chatWithBot({
        bot_id: botId,
        message: text,
        session_scope: "desktop:main",
        profile: "interactive",
      });
      appendTranscriptItem(botId, {
        flow_id: `bot:${botId}`,
        channel: "plain",
        node_key: null,
        attempt: 1,
        role: "assistant",
        runtime_id: resp.runtime_id,
        model_id: resp.model,
        content: resp.reply || "（无回复内容）",
        metadata_json: "{}",
        created_at: new Date().toISOString(),
      });
    } catch (e) {
      appendTranscriptItem(botId, {
        flow_id: `bot:${botId}`,
        channel: "plain",
        node_key: null,
        attempt: 1,
        role: "system",
        runtime_id: null,
        model_id: null,
        content: `调用失败：${String(e)}`,
        metadata_json: "{}",
        created_at: new Date().toISOString(),
      });
    } finally {
      setLiveTurn(null);
      setSending(false);
    }
  };

  const handleRunHeartbeat = async () => {
    if (!detail || sending) return;
    const botId = detail.config.id;
    setSending(true);
    try {
      const res = await api.runBotHeartbeat(botId);
      appendTranscriptItem(botId, {
        flow_id: `bot:${botId}`,
        channel: "plain",
        node_key: null,
        attempt: 1,
        role: res.silent ? "system" : "assistant",
        runtime_id: res.runtime_id,
        model_id: res.model,
        content: res.silent ? `自检完成：无异常（${res.silence_token}）` : res.output,
        metadata_json: "{}",
        created_at: new Date().toISOString(),
      });
    } catch (e) {
      toast.err(`自检失败：${String(e)}`);
    } finally {
      setSending(false);
    }
  };

  const handleSendRoom = async () => {
    if (!roomDetail || !roomDraft.trim() || sending) return;
    const text = roomDraft.trim();
    setRoomDraft("");
    setSending(true);
    try {
      await api.sendRoomMessage(roomDetail.room.id, text, {
        senderKind: "human",
        senderId: "owner",
        triggerBots: true,
      });
      await loadRoomDetail(roomDetail.room.id);
    } catch (e) {
      toast.err(`群消息发送失败：${String(e)}`);
    } finally {
      setSending(false);
    }
  };

  const handleCreateBot = async () => {
    const id = newId.trim();
    const name = newName.trim();
    if (!id || !name) {
      toast.err("请填写助手 ID 与名称");
      return;
    }
    try {
      const created = await api.createBot({
        id,
        name,
        description: newDesc.trim(),
        avatar: newAvatar || null,
        tags: newTags
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
        runtime_id: newRuntime || null,
        model: newModel || null,
      });
      if (newEffort) {
        await api.updateBotConfig({
          ...created.config,
          execution: { ...created.config.execution, reasoning_effort: newEffort },
        });
      }
      setCreateOpen(false);
      setNewId("");
      setNewName("");
      setNewDesc("");
      setNewTags("");
      setNewAvatar("preset:hoodie");
      setNewRuntime("");
      setNewModel("");
      setNewEffort("");
      await loadList();
      setSelectionKind("bot");
      setSelectedBotId(created.config.id);
      toast.ok(`已创建助手「${created.config.name}」`);
    } catch (e) {
      toast.err(`创建助手失败：${String(e)}`);
    }
  };

  const handleCreateRoom = async () => {
    const name = newRoomName.trim();
    if (!name || newRoomBots.length === 0) {
      toast.err("请填写群聊名称并至少选择 1 个助手");
      return;
    }
    try {
      const created = await api.createRoom({
        name,
        goal: newRoomGoal.trim(),
        bot_ids: newRoomBots,
        member_ids: newRoomMembers
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
        linked_flow_id: newRoomFlowId.trim() || null,
        external_account_id: newRoomExtAcc || null,
        max_bot_hops: Number.parseInt(newRoomMaxHops, 10) || 3,
      });
      setCreateRoomOpen(false);
      setNewRoomName("");
      setNewRoomGoal("");
      setNewRoomFlowId("");
      setNewRoomBots([]);
      setNewRoomMembers("");
      setNewRoomExtAcc("");
      setNewRoomMaxHops("3");
      await loadList();
      setSelectionKind("room");
      setSelectedRoomId(created.room.id);
      setRoomDetail(created);
      toast.ok(
        created.room.external_chat_id
          ? `已拉起飞书群「${created.room.name}」`
          : `已创建站内协作群「${created.room.name}」`
      );
    } catch (e) {
      toast.err(`创建群聊失败：${String(e)}`);
    }
  };

  const handleToggleDaemon = async () => {
    setDaemonBusy(true);
    try {
      if (daemon?.running) {
        await api.stopDaemon();
        toast.ok("已停止 zf daemon");
      } else {
        await api.startDaemonBackground();
        toast.ok("已在后台启动 zf daemon");
      }
      await loadList();
    } catch (e) {
      toast.err(`操作 Daemon 失败：${String(e)}`);
    } finally {
      setDaemonBusy(false);
    }
  };

  const handleOpenServiceModal = async () => {
    setDaemonPopOpen(false);
    setServiceModalOpen(true);
    setServiceBusy(true);
    try {
      setServiceInfo(await api.installDaemonService(true));
    } catch (e) {
      toast.err(`读取系统服务配置失败：${String(e)}`);
    } finally {
      setServiceBusy(false);
    }
  };

  const handleOpenTomlModal = async () => {
    if (!detail) return;
    setTomlError(null);
    try {
      const view = await api.getBotToml(detail.config.id);
      setTomlPath(view.path);
      setTomlDraft(view.content);
      setTomlModalOpen(true);
    } catch (e) {
      toast.err(`读取 bot.toml 失败：${String(e)}`);
    }
  };

  const handleSaveToml = async () => {
    if (!detail) return;
    setTomlSaving(true);
    setTomlError(null);
    try {
      const updated = await api.updateBotToml(detail.config.id, tomlDraft);
      setDetail(updated);
      await loadList();
      setTomlModalOpen(false);
      toast.ok("已保存 bot.toml");
    } catch (e) {
      setTomlError(String(e));
    } finally {
      setTomlSaving(false);
    }
  };

  const boundAccountConnected = Boolean(
    detail &&
      detail.config.channel_bindings.some((cb) =>
        channelAccounts.some((a) => a.id === cb.account_id && a.status === "connected")
      )
  );

  return (
    <div className="zf-asst-shell">
      {/* 极简顶栏：仅保留标题 + 克制 Daemon 状态点 + 新建菜单 */}
      <TitlebarPortal>
        <div
          data-tauri-drag-region
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            width: "100%",
            height: "100%",
            padding: "0 12px",
            gap: 8,
          }}
        >
          <div
            data-tauri-drag-region
            style={{ display: "inline-flex", alignItems: "center", gap: 8 }}
          >
            <span
              data-tauri-drag-region
              style={{
                fontSize: "var(--zf-text-sm)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              助手
            </span>
            <button
              ref={daemonTriggerRef}
              type="button"
              className="zf-asst-daemon-trigger"
              title="查看守护进程状态"
              onClick={() => setDaemonPopOpen((v) => !v)}
            >
              <span
                className={`zf-asst-status-dot ${daemon?.running ? "is-online" : ""}`.trim()}
              />
              <span>{daemon?.running ? "常驻在线" : "本地直连"}</span>
            </button>
            <Popover
              open={daemonPopOpen}
              onOpenChange={setDaemonPopOpen}
              triggerRef={daemonTriggerRef}
            >
              <div className="zf-asst-daemon-pop">
                <div className="zf-asst-daemon-pop-meta">
                  <strong style={{ color: "var(--zf-text-primary)" }}>
                    {daemon?.running ? "zf daemon 运行中" : "当前为本地直连模式"}
                  </strong>
                  <span className="zf-tabular">
                    {daemon?.running
                      ? `已连接 ${daemon.connected_clients} 个客户端 · 助手 ${daemon.bot_count}`
                      : "关闭桌面窗口后如需保持 IM 在线，可启动守护进程"}
                  </span>
                </div>
                <div className="zf-asst-daemon-pop-actions">
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={daemonBusy}
                    onClick={() => void handleToggleDaemon()}
                  >
                    {daemon?.running ? "停止 Daemon" : "启动 Daemon"}
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => void handleOpenServiceModal()}
                  >
                    <ServerCog size={13} strokeWidth={1.5} /> 开机自启服务
                  </Button>
                </div>
              </div>
            </Popover>
          </div>

          <DropdownMenu
            align="end"
            trigger={({ ref, toggle, ariaProps }) => (
              <Button ref={ref} variant="primary" size="sm" onClick={toggle} {...ariaProps}>
                <Plus size={13} strokeWidth={1.5} /> 新建
              </Button>
            )}
            items={[
              {
                id: "new-bot",
                label: "新建助手",
                icon: <Bot size={14} strokeWidth={1.5} />,
                onSelect: () => setCreateOpen(true),
              },
              {
                id: "new-room",
                label: "发起协作群聊",
                icon: <Users size={14} strokeWidth={1.5} />,
                onSelect: () => setCreateRoomOpen(true),
              },
            ]}
          />
        </div>
      </TitlebarPortal>

      {/* 左栏：微信 / 飞书式清爽会话列表 */}
      <aside className="zf-asst-sidebar">
        <div className="zf-asst-sidebar-top">
          <Input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder="搜索助手或群聊"
          />
          <div className="zf-asst-filter-tabs" role="tablist" aria-label="筛选会话类型">
            {(
              [
                { id: "all", label: "全部" },
                { id: "bot", label: "助手" },
                { id: "room", label: "群聊" },
              ] as const
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                role="tab"
                aria-selected={listFilter === tab.id}
                className={`zf-asst-filter-tab ${listFilter === tab.id ? "is-active" : ""}`.trim()}
                onClick={() => setListFilter(tab.id)}
              >
                {tab.label}
              </button>
            ))}
          </div>
        </div>

        <div className="zf-asst-conv-list">
          {filteredBots.map((b) => {
            const active = selectionKind === "bot" && b.id === selectedBotId;
            const rtLabel = b.runtime_id
              ? resolveRuntimeDisplayName(runtimeConfigs, b.runtime_id)
              : "";
            const modelInfo = b.model
              ? resolveModelDisplayInfo(runtimeConfigs, b.runtime_id, b.model)
              : null;
            // 卡片低调小字同时展示运行时与友好模型名，不喧宾夺主
            const subParts = [rtLabel, modelInfo?.label].filter(Boolean);
            const sub = subParts.length > 0 ? subParts.join(" · ") : "自动选择运行时与模型";
            const subTitle = modelInfo?.tooltip
              ? `${rtLabel || "自动运行时"} · ${modelInfo.tooltip}`
              : sub;
            const isOnline = onlineBotIds.has(b.id);
            return (
              <button
                key={`bot:${b.id}`}
                type="button"
                className={`zf-asst-conv-item ${active ? "is-active" : ""}`.trim()}
                onClick={() => {
                  setSelectionKind("bot");
                  setSelectedBotId(b.id);
                }}
              >
                <BotAvatar
                  botId={b.id}
                  avatar={b.avatar}
                  size={32}
                  online={isOnline}
                  disabled={!b.enabled}
                  title={b.name}
                />
                <div className="zf-asst-conv-main">
                  <div className="zf-asst-conv-row">
                    <span className="zf-asst-conv-name">{b.name}</span>
                    {!b.enabled && <span className="zf-asst-conv-tag">已停用</span>}
                  </div>
                  <div className="zf-asst-conv-sub" title={subTitle}>
                    {sub}
                  </div>
                </div>
              </button>
            );
          })}

          {filteredRooms.map((r) => {
            const active = selectionKind === "room" && r.id === selectedRoomId;
            return (
              <button
                key={`room:${r.id}`}
                type="button"
                className={`zf-asst-conv-item ${active ? "is-active" : ""}`.trim()}
                onClick={() => {
                  setSelectionKind("room");
                  setSelectedRoomId(r.id);
                }}
              >
                <div className="zf-asst-avatar is-room">
                  <Users size={15} strokeWidth={1.5} />
                </div>
                <div className="zf-asst-conv-main">
                  <div className="zf-asst-conv-row">
                    <span className="zf-asst-conv-name">{r.name}</span>
                    <span className="zf-asst-conv-tag">
                      {r.external_chat_id ? "飞书群" : "群聊"}
                    </span>
                  </div>
                  <div className="zf-asst-conv-sub">
                    {r.blackboard.goal || `协作群聊 · 上限 ${r.max_bot_hops} 跳`}
                  </div>
                </div>
              </button>
            );
          })}

          {filteredBots.length === 0 && filteredRooms.length === 0 && (
            <div
              style={{
                padding: "24px 12px",
                textAlign: "center",
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
              }}
            >
              未找到匹配会话
            </div>
          )}
        </div>
      </aside>

      {/* 主舞台：1v1 对话（与 ZeroFlow 普通对话完全一致）或 微信/飞书风格群聊 */}
      <main className="zf-asst-stage">
        {selectionKind === "room" ? (
          !roomDetail ? (
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
              <EmptyState
                icon={<Users size={22} strokeWidth={1.5} />}
                title="选择或发起协作群聊"
                description="将多个助手拉入同一群聊协作，可选同步拉起真实飞书群。"
                action={
                  <Button variant="primary" size="sm" onClick={() => setCreateRoomOpen(true)}>
                    <Plus size={13} strokeWidth={1.5} /> 发起协作群聊
                  </Button>
                }
              />
            </div>
          ) : (
            <>
              <header className="zf-asst-stage-head">
                <div className="zf-asst-stage-identity">
                  <div className="zf-asst-avatar is-room">
                    <Users size={15} strokeWidth={1.5} />
                  </div>
                  <div className="zf-asst-stage-titles">
                    <div className="zf-asst-stage-name">{roomDetail.room.name}</div>
                    <div className="zf-asst-stage-meta">
                      <span className="zf-tabular">{roomDetail.members.length} 名成员</span>
                      {roomDetail.room.external_chat_id && <span>· 已桥接飞书</span>}
                      {roomDetail.room.blackboard.goal && (
                        <span>· {roomDetail.room.blackboard.goal}</span>
                      )}
                    </div>
                  </div>
                </div>
                <div className="zf-asst-stage-actions">
                  <Button
                    variant="ghost"
                    size="icon"
                    title="群聊信息与黑板"
                    aria-label="群聊信息与黑板"
                    onClick={() => setDrawerOpen(true)}
                  >
                    <Settings2 size={15} strokeWidth={1.5} />
                  </Button>
                </div>
              </header>
              <RoomChatStage
                roomDetail={roomDetail}
                bots={bots}
                draft={roomDraft}
                sending={sending}
                onDraftChange={setRoomDraft}
                onSend={() => void handleSendRoom()}
              />
            </>
          )
        ) : !detail ? (
          <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
            <EmptyState
              icon={<Bot size={22} strokeWidth={1.5} />}
              title="选择或创建一个助手"
              description="ZeroFlow 提供记忆、工作模式、工作流与飞书接入等能力，不预定义固定角色。"
              action={
                <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
                  <Plus size={13} strokeWidth={1.5} /> 新建助手
                </Button>
              }
            />
          </div>
        ) : (
          <>
            <header className="zf-asst-stage-head">
              <div className="zf-asst-stage-identity">
                <BotAvatar
                  botId={detail.config.id}
                  avatar={detail.config.avatar}
                  size={34}
                  online={boundAccountConnected}
                  title={detail.config.name}
                />
                <div className="zf-asst-stage-titles">
                  <div className="zf-asst-stage-name">{detail.config.name}</div>
                  <div className="zf-asst-stage-meta">
                    <span>{activeRuntimeLabel || "自动运行时"}</span>
                    {activeModelInfo && (
                      <span title={activeModelInfo.tooltip}>· {activeModelInfo.label}</span>
                    )}
                    {effectiveEffort && <span>· {effectiveEffort}</span>}
                    {boundAccountConnected && <span>· IM 在线</span>}
                  </div>
                </div>
              </div>
              <div className="zf-asst-stage-actions">
                <Button
                  variant="ghost"
                  size="icon"
                  title="执行一次周期自检"
                  aria-label="执行一次周期自检"
                  disabled={sending}
                  onClick={() => void handleRunHeartbeat()}
                >
                  <HeartPulse size={15} strokeWidth={1.5} />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  title="助手设置"
                  aria-label="助手设置"
                  onClick={() => setDrawerOpen(true)}
                >
                  <Settings2 size={15} strokeWidth={1.5} />
                </Button>
              </div>
            </header>

            {/* 1v1 时间线直接复用 ZeroFlow 原生 MessagesTimeline */}
            <div className="zf-asst-direct-timeline">
              <MessagesTimeline
                items={activeBotTranscript}
                liveTurn={liveTurn}
                emptyTitle={`向「${detail.config.name}」发送消息开始对话`}
                runtimeConfigs={runtimeConfigs}
              />
            </div>

            {/* 底部输入栏直接复用 ZeroFlow 原生 ChatComposer（含运行时 / 模型 / 推理强度选择） */}
            <div className="zf-asst-direct-composer">
              <ChatComposer
                runtimeConfigs={runtimeConfigs}
                selectedRuntimeId={effectiveRuntimeId}
                selectedModelId={effectiveModelId}
                selectedEffort={effectiveEffort}
                onSelectModel={(rt, model, eff) => {
                  void handleComposerSelectModel(rt, model, eff);
                }}
                onSelectEffort={(eff) => {
                  void handleComposerSelectEffort(eff);
                }}
                onSend={handleSendBotChat}
                isBusy={sending}
                draftKey={`bot:${detail.config.id}`}
              />
            </div>
          </>
        )}
      </main>

      {/* 助手配置大弹窗（Antigravity 风格纵向标签页）或 群聊信息抽屉 */}
      {selectionKind === "room" ? (
        <RoomInfoDrawer
          open={drawerOpen}
          onClose={() => setDrawerOpen(false)}
          roomDetail={roomDetail}
          bots={bots}
          onRoomUpdated={setRoomDetail}
          onRefreshList={loadList}
          onRoomArchived={async () => {
            setSelectedRoomId(null);
            await loadList();
          }}
        />
      ) : (
        <AssistantConfigModal
          open={drawerOpen}
          onClose={() => setDrawerOpen(false)}
          detail={detail}
          runtimeConfigs={runtimeConfigs}
          channelPlugins={channelPlugins}
          channelAccounts={channelAccounts}
          actions={actions}
          auditLogs={auditLogs}
          onDetailChange={setDetail}
          onRefreshList={loadList}
          onRefreshActions={refreshActions}
          onRefreshAudit={refreshAudit}
          onRunHeartbeat={() => void handleRunHeartbeat()}
          onCloneBot={() => {
            if (!detail) return;
            const newBotId = `${detail.config.id}-copy`;
            void api
              .cloneBot(detail.config.id, newBotId, `${detail.config.name} 副本`)
              .then(async (cloned) => {
                await loadList();
                setSelectedBotId(cloned.config.id);
                toast.ok(`已克隆为「${cloned.config.name}」`);
              })
              .catch((e) => toast.err(`克隆失败：${String(e)}`));
          }}
          onDeleteBot={() => {
            if (!detail) return;
            const targetId = detail.config.id;
            const targetName = detail.config.name;
            void api
              .deleteBot(targetId, false)
              .then(async () => {
                setDrawerOpen(false);
                setSelectedBotId(null);
                await loadList();
                toast.ok(`已归档删除「${targetName}」`);
              })
              .catch((e) => toast.err(`删除失败：${String(e)}`));
          }}
          onOpenTomlEditor={() => void handleOpenTomlModal()}
        />
      )}

      {/* 新建助手弹窗（支持直接指定运行时 / 模型 / 推理强度） */}
      <Modal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="新建助手"
        subtitle="自由创建并组合运行时、模型、推理强度、飞书接入与记忆。"
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setCreateOpen(false)}>
              取消
            </Button>
            <Button variant="primary" size="sm" onClick={() => void handleCreateBot()}>
              创建
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="zf-asst-field-grid-2">
            <Field label="助手 ID" hint="字母、数字、连字符">
              <Input value={newId} onChange={(e) => setNewId(e.target.value)} placeholder="my-helper" />
            </Field>
            <Field label="显示名称">
              <Input value={newName} onChange={(e) => setNewName(e.target.value)} placeholder="项目协调助手" />
            </Field>
          </div>
          <Field label="默认头像">
            <div className="zf-bot-avatar-grid">
              {BOT_AVATAR_PRESETS.map((preset) => {
                const val = `preset:${preset.id}`;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    className={`zf-bot-avatar-option ${newAvatar === val ? "is-selected" : ""}`.trim()}
                    title={preset.label}
                    onClick={() => setNewAvatar(val)}
                  >
                    <BotAvatar botId={newId || preset.id} avatar={val} size={30} />
                  </button>
                );
              })}
            </div>
          </Field>
          <Field label="简介">
            <Input value={newDesc} onChange={(e) => setNewDesc(e.target.value)} placeholder="一句话说明职责" />
          </Field>
          <Field label="运行时">
            <Select
              value={newRuntime}
              onValueChange={(v) => {
                setNewRuntime(v);
                setNewModel("");
                setNewEffort("");
              }}
              options={[
                { value: "", label: "自动选择已启用运行时" },
                ...runtimeConfigs.map((r) => ({
                  value: r.runtime_id,
                  label: resolveRuntimeDisplayName(runtimeConfigs, r.runtime_id),
                })),
              ]}
            />
          </Field>
          <div className="zf-asst-field-grid-2">
            <Field label="模型">
              <Select value={newModel} onValueChange={setNewModel} options={createModelOptions} />
            </Field>
            <Field label="推理强度">
              <Select value={newEffort} onValueChange={setNewEffort} options={createEffortOptions} />
            </Field>
          </div>
          <Field label="标签（可选，逗号分隔）">
            <Input value={newTags} onChange={(e) => setNewTags(e.target.value)} placeholder="ops, release" />
          </Field>
        </div>
      </Modal>

      {/* 发起协作群聊 / 拉飞书群弹窗 */}
      <Modal
        open={createRoomOpen}
        onClose={() => setCreateRoomOpen(false)}
        title="发起协作群聊"
        subtitle="将多个自定义助手拉到同一群聊协作，可选同步拉起真实飞书群。"
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setCreateRoomOpen(false)}>
              取消
            </Button>
            <Button variant="primary" size="sm" onClick={() => void handleCreateRoom()}>
              创建群聊
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="群聊名称">
            <Input
              value={newRoomName}
              onChange={(e) => setNewRoomName(e.target.value)}
              placeholder="例如：版本发布协同群"
            />
          </Field>
          <Field label="群目标">
            <Input
              value={newRoomGoal}
              onChange={(e) => setNewRoomGoal(e.target.value)}
              placeholder="例如：跟进联调阻塞并确认发布"
            />
          </Field>
          <Field label="邀请助手（至少 1 个）">
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {bots.map((b) => {
                const selected = newRoomBots.includes(b.id);
                return (
                  <Button
                    key={b.id}
                    variant={selected ? "primary" : "secondary"}
                    size="sm"
                    onClick={() =>
                      setNewRoomBots((prev) =>
                        selected ? prev.filter((x) => x !== b.id) : [...prev, b.id]
                      )
                    }
                  >
                    {b.name}
                  </Button>
                );
              })}
            </div>
          </Field>
          <div className="zf-asst-field-grid-2">
            <Field label="关联工作流 ID（可选）">
              <Input
                value={newRoomFlowId}
                onChange={(e) => setNewRoomFlowId(e.target.value)}
                placeholder="flow-xxxxxxxx"
              />
            </Field>
            <Field label="最大委托跳数">
              <Input
                value={newRoomMaxHops}
                onChange={(e) => setNewRoomMaxHops(e.target.value)}
                placeholder="3"
              />
            </Field>
          </div>
          <Field label="同步拉起真实飞书群（可选）">
            <Select
              value={newRoomExtAcc}
              onValueChange={setNewRoomExtAcc}
              options={[
                { value: "", label: "仅站内群聊" },
                ...channelAccounts.map((a) => ({
                  value: a.id,
                  label: `${a.display_name} (${a.id})`,
                })),
              ]}
            />
          </Field>
          {newRoomExtAcc && (
            <Field label="同事飞书 open_id（逗号分隔，可选）">
              <Input
                value={newRoomMembers}
                onChange={(e) => setNewRoomMembers(e.target.value)}
                placeholder="ou_xxx, ou_yyy"
              />
            </Field>
          )}
        </div>
      </Modal>

      {/* bot.toml 原文编辑器 Modal */}
      <Modal
        open={tomlModalOpen}
        onClose={() => setTomlModalOpen(false)}
        title={detail ? `编辑 ${detail.config.id} 的 bot.toml` : "编辑 bot.toml"}
        subtitle="直接修改声明式配置原文，保存时自动执行结构与主键校验。"
        footer={
          <>
            <Button variant="secondary" onClick={() => setTomlModalOpen(false)}>
              取消
            </Button>
            <Button variant="primary" disabled={tomlSaving} onClick={() => void handleSaveToml()}>
              {tomlSaving ? "保存中…" : "校验并保存"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {tomlPath && (
            <div
              style={{
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
                fontFamily: "var(--zf-font-mono)",
                wordBreak: "break-all",
              }}
            >
              {tomlPath}
            </div>
          )}
          <Textarea
            rows={18}
            value={tomlDraft}
            onChange={(e) => setTomlDraft(e.target.value)}
            style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)" }}
          />
          {tomlError && (
            <div
              style={{
                padding: "8px 10px",
                borderRadius: "var(--zf-radius-md)",
                border: "1px solid var(--zf-err)",
                background: "var(--zf-bg-canvas)",
                color: "var(--zf-err)",
                fontSize: "var(--zf-text-xs)",
                whiteSpace: "pre-wrap",
                fontFamily: "var(--zf-font-mono)",
              }}
            >
              {tomlError}
            </div>
          )}
        </div>
      </Modal>

      {/* Daemon 开机自启系统服务 Modal */}
      <Modal
        open={serviceModalOpen}
        onClose={() => setServiceModalOpen(false)}
        title="Daemon 开机自启服务"
        subtitle="将无头守护进程注册为用户级后台服务，关闭窗口后仍保持飞书长连接与定时巡检。"
        footer={
          <>
            <Button variant="secondary" onClick={() => setServiceModalOpen(false)}>
              关闭
            </Button>
            <Button
              variant="secondary"
              disabled={serviceBusy}
              onClick={() => {
                setServiceBusy(true);
                void api
                  .uninstallDaemonService(false)
                  .then((res) => {
                    setServiceInfo(res);
                    toast.ok(res.message || "已卸载自启服务");
                  })
                  .catch((e) => toast.err(`卸载失败：${String(e)}`))
                  .finally(() => setServiceBusy(false));
              }}
            >
              卸载
            </Button>
            <Button
              variant="primary"
              disabled={serviceBusy}
              onClick={() => {
                setServiceBusy(true);
                void api
                  .installDaemonService(false)
                  .then((res) => {
                    setServiceInfo(res);
                    toast.ok(res.message || "已安装开机自启服务");
                  })
                  .catch((e) => toast.err(`安装失败：${String(e)}`))
                  .finally(() => setServiceBusy(false));
              }}
            >
              {serviceBusy ? "处理中…" : "安装开机自启"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {serviceInfo ? (
            <>
              <div className="zf-room-blackboard-card">
                <div>
                  平台 / 服务：{serviceInfo.platform} · {serviceInfo.service_name}
                </div>
                <div style={{ wordBreak: "break-all" }}>路径：{serviceInfo.config_path}</div>
                <div>状态：{serviceInfo.message}</div>
              </div>
              {serviceInfo.rendered_config && (
                <pre
                  style={{
                    margin: 0,
                    padding: 10,
                    maxHeight: 260,
                    overflow: "auto",
                    borderRadius: "var(--zf-radius-md)",
                    border: "1px solid var(--zf-border-subtle)",
                    background: "var(--zf-bg-canvas)",
                    color: "var(--zf-text-primary)",
                    fontSize: "var(--zf-text-2xs)",
                    fontFamily: "var(--zf-font-mono)",
                    whiteSpace: "pre-wrap",
                  }}
                >
                  {serviceInfo.rendered_config}
                </pre>
              )}
            </>
          ) : (
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
              {serviceBusy ? "加载服务配置预览中…" : "暂无配置预览"}
            </div>
          )}
        </div>
      </Modal>
    </div>
  );
}

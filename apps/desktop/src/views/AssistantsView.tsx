import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Bot,
  Clock,
  HeartPulse,
  MessageCircle,
  MessageSquareText,
  Monitor,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Search,
  Settings2,
  Users,
  WifiOff,
} from "lucide-react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { AssistantConfigModal } from "../components/assistants/AssistantConfigModal";
import { BotAvatar } from "../components/assistants/BotAvatar";
import { BotAvatarEditor } from "../components/assistants/BotAvatarEditor";
import { defaultRoomMark, RoomAvatar } from "../components/assistants/roomAvatar";
import {
  DESKTOP_SCOPE,
  formatBotScopeLabel,
  formatBotScopeSubtitle,
  hydrateAssistantSummaries,
  hydrateBotMessages,
  isBotScopeWorking,
  isBotWorking,
  makeBotKey,
  makeBotScopeKey,
  markBotScopeRead,
  markRoomRead,
  registerFederatedAssistantsDirectory,
  runBotHeartbeatInStore,
  sendBotMessageInStore,
  setBotActiveScope,
  setLastAssistantSelection,
  setTargetSending,
  syncRoomMessagesSnapshot,
  useBotChatStore,
} from "../components/assistants/botChatStore";
import { buildDirectoryFromRoomDetail } from "../components/assistants/roomMentions";
import { RoomChatStage } from "../components/assistants/RoomChatStage";
import { RoomInfoDrawer } from "../components/assistants/RoomInfoDrawer";
import { ChatComposer, type HostMentionOption } from "../components/chat/ChatComposer";
import { MessagesTimeline } from "../components/chat/MessagesTimeline";
import type { ChatAttachment } from "../components/chat/chatTypes";
import {
  FederatedErrorsBanner,
  HostSourceBadge,
  resolveHostDisplayName,
} from "../components/remote/HostSourceBadge";
import {
  Button,
  DropdownMenu,
  EmptyState,
  Field,
  FollowRuntimeLabel,
  Input,
  Modal,
  ModelBrandIcon,
  ModelBrandLabel,
  RuntimeBrandIcon,
  RuntimeBrandLabel,
  Select,
  Sheet,
  SheetHeader,
  Textarea,
  toast,
} from "../components/ui";
import { LOCAL_HOST_ID, subscribeHostEvent, useHostStore } from "../stores/hostStore";
import type {
  ActionItemRecord,
  BotAuditLogRecord,
  BotDetailView,
  BotSummaryRecord,
  ChannelAccountRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  HostErrorItem,
  HostTagged,
  RoomDetailView,
  RuntimeView,
} from "../types";
import {
  formatReasoningEffortLabel,
  isSameBrandAsRuntime,
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";

interface Props {
  leadingSlot?: ReactNode;
  runtimeConfigs: RuntimeView[];
  onOpenChannelSettings?: () => void;
}

type SelectionKind = "bot" | "room";
type ListFilterKind = "all" | "bot" | "room";

const EFFORT_OPTIONS_FALLBACK = ["low", "medium", "high"];

/** 格式化左侧会话列表紧凑时间（当天显示 HH:mm，往日显示 MM/DD）。 */
function formatConvTime(iso: string | undefined): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const now = new Date();
  const sameDay =
    d.getFullYear() === now.getFullYear() &&
    d.getMonth() === now.getMonth() &&
    d.getDate() === now.getDate();
  if (sameDay) {
    return `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  }
  return `${String(d.getMonth() + 1).padStart(2, "0")}/${String(d.getDate()).padStart(2, "0")}`;
}

/** 格式化未读消息个数（超过 99 显示 99+）。 */
function formatUnreadCount(count: number): string {
  return count > 99 ? "99+" : String(count);
}

/**
 * ZeroFlow v8.0「助手与群聊」极简两栏 IM 工作台：
 * - 左栏：微信 / 飞书式清爽会话列表（圆角头像、飞书在线小绿点、模型/目标副标题）；
 * - 1v1 助手对话：直接复用 ZeroFlow 原生 MessagesTimeline 与 ChatComposer（可实时切换运行时 / 模型 / 思考等级）；
 * - 协作群聊：采用 RoomChatStage（仅显示最终消息，省略工具轨迹）；
 * - 所有低频配置收进按需展开的右侧设置抽屉（AssistantSettingsDrawer / RoomInfoDrawer）。
 */
export function AssistantsView({
  leadingSlot,
  runtimeConfigs,
  onOpenChannelSettings,
}: Props) {
  const botChat = useBotChatStore();
  const { hosts: savedHosts, statuses: hostStatuses } = useHostStore();
  const [federatedBots, setFederatedBots] = useState<HostTagged<BotSummaryRecord>[]>([]);
  const [botHostErrors, setBotHostErrors] = useState<HostErrorItem[]>([]);
  const [rooms, setRooms] = useState<CollaborationRoomRecord[]>([]);
  const [channelPlugins, setChannelPlugins] = useState<ChannelPluginInfo[]>([]);
  const [channelAccounts, setChannelAccounts] = useState<ChannelAccountRecord[]>([]);

  const [selectionKind, setSelectionKind] = useState<SelectionKind>(
    () => botChat.lastSelection.kind
  );
  const [selectedBotHostId, setSelectedBotHostId] = useState<string>(
    () => botChat.lastSelection.botHostId || LOCAL_HOST_ID
  );
  const [selectedBotId, setSelectedBotId] = useState<string | null>(
    () => botChat.lastSelection.botId
  );
  const [selectedRoomId, setSelectedRoomId] = useState<string | null>(
    () => botChat.lastSelection.roomId
  );
  // 将详情与所属 hostId 原子绑定，彻底杜绝切机/慢速加载期新旧主机错配
  const [detailState, setDetailState] = useState<{
    hostId: string;
    view: BotDetailView;
  } | null>(null);
  // 按目标主机隔离的 IM 通道插件与账号状态（仅当 hostId === selectedBotHostId 时生效）
  const [botChannelState, setBotChannelState] = useState<{
    hostId: string;
    plugins: ChannelPluginInfo[];
    accounts: ChannelAccountRecord[];
  } | null>(null);
  const [botLoadError, setBotLoadError] = useState<string | null>(null);
  const [roomDetail, setRoomDetail] = useState<RoomDetailView | null>(null);
  const [actions, setActions] = useState<ActionItemRecord[]>([]);
  const [auditLogs, setAuditLogs] = useState<BotAuditLogRecord[]>([]);
  // 按 hostId 缓存远端主机的 runtimeConfigs，确保跨机助手始终使用所属主机的友好名与模型列表
  const [hostRuntimesMap, setHostRuntimesMap] = useState<Record<string, RuntimeView[]>>({});
  // 当前 1v1 对话选定的执行目标主机（默认随当前 Bot 的 remote.default_target_host 同步）
  const [chatTargetHostId, setChatTargetHostId] = useState<string>(LOCAL_HOST_ID);
  const { t } = useI18n();
  const botLoadSeqRef = useRef(0);
  const selectedBotHostIdRef = useRef(selectedBotHostId);
  selectedBotHostIdRef.current = selectedBotHostId;
  const selectedBotIdRef = useRef(selectedBotId);
  selectedBotIdRef.current = selectedBotId;
  // 仅当详情所属 hostId 与 botId 和当前选中完全一致时才视作有效详情
  const detail = useMemo(
    () =>
      detailState &&
      detailState.hostId === selectedBotHostId &&
      detailState.view.config.id === selectedBotId
        ? detailState.view
        : null,
    [detailState, selectedBotHostId, selectedBotId]
  );
  // 当前选中助手所属主机的 IM 通道与账号（远端绝不混用本机账号）
  const activeBotChannelPlugins = useMemo(
    () => (botChannelState && botChannelState.hostId === selectedBotHostId ? botChannelState.plugins : []),
    [botChannelState, selectedBotHostId]
  );
  const activeBotChannelAccounts = useMemo(
    () => (botChannelState && botChannelState.hostId === selectedBotHostId ? botChannelState.accounts : []),
    [botChannelState, selectedBotHostId]
  );

  const [searchQuery, setSearchQuery] = useState("");
  const [listFilter, setListFilter] = useState<ListFilterKind>("all");
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [scopePaneOpen, setScopePaneOpen] = useState(true);
  const [scopeSearch, setScopeSearch] = useState("");

  // 群聊输入草稿
  const [roomDraft, setRoomDraft] = useState("");

  // 新建助手弹窗（支持选择创建所在主机以及运行时、模型与思考等级）
  const [createOpen, setCreateOpen] = useState(false);
  const [createTargetHostId, setCreateTargetHostId] = useState<string>(LOCAL_HOST_ID);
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
  const [newRoomAvatar, setNewRoomAvatar] = useState<string | null>("mark:trio");

  // bot.toml 原文编辑 Modal（记录打开时刻的主机与助手 ID，防止切换后错写）
  const [tomlModalOpen, setTomlModalOpen] = useState(false);
  const [tomlTarget, setTomlTarget] = useState<{ hostId: string; botId: string } | null>(null);
  const [tomlPath, setTomlPath] = useState("");
  const [tomlDraft, setTomlDraft] = useState("");
  const [tomlError, setTomlError] = useState<string | null>(null);
  const [tomlSaving, setTomlSaving] = useState(false);

  const ensureHostRuntimes = useCallback(
    async (hostId: string) => {
      if (!hostId || hostId === LOCAL_HOST_ID) return;
      try {
        const list = await api.forHost(hostId).listRuntimeConfigs();
        setHostRuntimesMap((prev) => ({ ...prev, [hostId]: list }));
      } catch {
        // 远端离线时静默保留空列表，不回退本机运行时
      }
    },
    []
  );

  const loadList = useCallback(async () => {
    try {
      const [fedRes, roomList, plugs, accs] = await Promise.all([
        api.federated.listAssistants(),
        api.listRooms(false),
        api.listChannelPlugins(),
        api.listChannelAccounts(),
      ]);
      const botEntries = fedRes.items;
      setFederatedBots(botEntries);
      setBotHostErrors(fedRes.host_errors);
      setRooms(roomList);
      setChannelPlugins(plugs);
      setChannelAccounts(accs);
      // 若当前选中助手在本机，顺手同步当前主机的 IM 通道状态；若在远端则异步刷新该远端主机
      const curHostId = selectedBotHostIdRef.current;
      if (curHostId === LOCAL_HOST_ID) {
        setBotChannelState({ hostId: LOCAL_HOST_ID, plugins: plugs, accounts: accs });
      } else {
        const targetClient = api.forHost(curHostId);
        void Promise.all([
          targetClient.listChannelPlugins().catch(() => []),
          targetClient.listChannelAccounts().catch(() => []),
        ]).then(([remotePlugs, remoteAccs]) => {
          if (selectedBotHostIdRef.current !== curHostId) return;
          setBotChannelState({ hostId: curHostId, plugins: remotePlugs, accounts: remoteAccs });
        });
      }
      registerFederatedAssistantsDirectory(botEntries, roomList);

      // 预拉取在线远端主机的运行时列表，确保左侧列表副标题也能映射友好名称
      const remoteHostIds = Array.from(
        new Set(botEntries.map((e) => e.host_id).filter((id) => id !== LOCAL_HOST_ID))
      );
      for (const hid of remoteHostIds) {
        void ensureHostRuntimes(hid);
      }

      setSelectedBotId((prevId) => {
        if (
          prevId &&
          botEntries.some(
            (e) => e.host_id === selectedBotHostIdRef.current && e.item.id === prevId
          )
        ) {
          return prevId;
        }
        const first = botEntries[0];
        if (first) {
          setSelectedBotHostId(first.host_id);
          return first.item.id;
        }
        return null;
      });
      setSelectedRoomId((prev) => {
        if (prev && roomList.some((r) => r.id === prev)) return prev;
        return roomList[0]?.id ?? null;
      });
    } catch (e) {
      toast.err(`加载助手与群聊列表失败：${String(e)}`);
    }
  }, [ensureHostRuntimes]);

  const loadBotDetail = useCallback(
    async (hostId: string, botId: string) => {
      const seq = ++botLoadSeqRef.current;
      setDetailState(null);
      setBotChannelState(null);
      setActions([]);
      setAuditLogs([]);
      setChatTargetHostId(LOCAL_HOST_ID);
      setBotLoadError(null);
      const client = api.forHost(hostId);
      try {
        const [d, acts, logs, plugs, accs] = await Promise.all([
          client.showBot(botId),
          client.listActionItems({ active_only: false }).catch(() => []),
          client.listBotAuditLogs(botId, 30).catch(() => []),
          client.listChannelPlugins().catch(() => []),
          client.listChannelAccounts().catch(() => []),
        ]);
        if (seq !== botLoadSeqRef.current) return;
        setDetailState({ hostId, view: d });
        setBotChannelState({ hostId, plugins: plugs, accounts: accs });
        setActions(acts);
        setAuditLogs(logs);
        setChatTargetHostId(d.config.remote?.default_target_host?.trim() || LOCAL_HOST_ID);
        if (hostId !== LOCAL_HOST_ID) {
          void ensureHostRuntimes(hostId);
        }
      } catch (e) {
        if (seq !== botLoadSeqRef.current) return;
        setDetailState(null);
        setBotChannelState(null);
        setActions([]);
        setAuditLogs([]);
        const errText = String(e);
        setBotLoadError(errText);
        toast.err(`读取助手详情失败：${errText}`);
      }
    },
    [ensureHostRuntimes]
  );

  const loadRoomDetail = useCallback(async (roomId: string) => {
    try {
      const d = await api.showRoom(roomId);
      setRoomDetail(d);
      syncRoomMessagesSnapshot(roomId, d.recent_messages);
    } catch (e) {
      toast.err(`读取群聊详情失败：${String(e)}`);
    }
  }, []);

  const refreshActions = useCallback(async () => {
    try {
      setActions(await api.forHost(selectedBotHostId).listActionItems({ active_only: false }));
    } catch {
      // 忽略次要刷新异常
    }
  }, [selectedBotHostId]);

  const refreshAudit = useCallback(async () => {
    if (!detail) return;
    try {
      setAuditLogs(await api.forHost(selectedBotHostId).listBotAuditLogs(detail.config.id, 30));
    } catch {
      // 忽略次要刷新异常
    }
  }, [detail, selectedBotHostId]);

  useEffect(() => {
    void loadList().then(() => hydrateAssistantSummaries());
  }, [loadList]);

  // 订阅统一主机事件桥中的群消息更新：若正是当前打开的群聊立即刷新消息舞台并自动已读
  useEffect(() => {
    let active = true;
    const cleanup = subscribeHostEvent<{ room_id?: string }>(
      "zeroflow://room-messages-updated",
      (envelope) => {
        if (!active) return;
        if (envelope.host_id !== LOCAL_HOST_ID) return;
        const rid = envelope.payload?.room_id?.trim();
        if (selectionKind === "room" && selectedRoomId && (!rid || rid === selectedRoomId)) {
          void loadRoomDetail(selectedRoomId);
        }
      }
    );
    return () => {
      active = false;
      cleanup();
    };
  }, [selectionKind, selectedRoomId, loadRoomDetail]);

  useEffect(() => {
    setLastAssistantSelection({
      kind: selectionKind,
      botHostId: selectedBotHostId,
      botId: selectedBotId,
      roomId: selectedRoomId,
    });
  }, [selectionKind, selectedBotHostId, selectedBotId, selectedRoomId]);

  useEffect(() => {
    if (selectionKind === "bot" && selectedBotId) {
      void loadBotDetail(selectedBotHostId, selectedBotId);
      void hydrateBotMessages(selectedBotId, false, undefined, selectedBotHostId);
      markBotScopeRead(selectedBotId, undefined, selectedBotHostId);
    } else if (selectionKind === "bot") {
      botLoadSeqRef.current += 1;
      setDetailState(null);
      setBotChannelState(null);
      setActions([]);
      setAuditLogs([]);
      setChatTargetHostId(LOCAL_HOST_ID);
      setBotLoadError(null);
    }
  }, [selectionKind, selectedBotHostId, selectedBotId, loadBotDetail]);

  useEffect(() => {
    if (selectionKind === "room" && selectedRoomId) {
      void loadRoomDetail(selectedRoomId);
      markRoomRead(selectedRoomId);
    } else if (selectionKind === "room") {
      setRoomDetail(null);
    }
  }, [selectionKind, selectedRoomId, loadRoomDetail]);

  // 将联邦 Bot 列表映射为群聊目录可用形态（远端成员 ID 统一使用 ${hostId}::${botId}，本机保持裸 id 兼容旧数据）
  const roomMemberBots = useMemo<BotSummaryRecord[]>(
    () =>
      federatedBots.map((entry) =>
        entry.host_id === LOCAL_HOST_ID
          ? entry.item
          : {
              ...entry.item,
              id: makeBotKey(entry.host_id, entry.item.id),
            }
      ),
    [federatedBots]
  );

  // 按主机分组联邦 Bot（供发起群聊弹窗按主机选择成员）
  const groupedBotsByHost = useMemo(() => {
    const groups = new Map<string, HostTagged<BotSummaryRecord>[]>();
    for (const entry of federatedBots) {
      const list = groups.get(entry.host_id) ?? [];
      list.push(entry);
      groups.set(entry.host_id, list);
    }
    return Array.from(groups.entries());
  }, [federatedBots]);

  // 供 ChatComposer 使用的 @主机名 与底部目标执行主机选项
  const hostMentionOptions = useMemo<HostMentionOption[]>(() => {
    const list: HostMentionOption[] = [
      { id: LOCAL_HOST_ID, name: "本机", kind: "local", online: true },
    ];
    for (const h of savedHosts) {
      const st = hostStatuses[h.id];
      list.push({
        id: h.id,
        name: h.name,
        kind: h.kind,
        online: st?.phase === "connected",
      });
    }
    return list;
  }, [savedHosts, hostStatuses]);

  const onlineHostCreateOptions = useMemo(() => {
    const opts: Array<{ value: string; label: string }> = [
      { value: LOCAL_HOST_ID, label: "本机" },
    ];
    for (const h of savedHosts) {
      if (hostStatuses[h.id]?.phase === "connected") {
        opts.push({ value: h.id, label: `${h.name}（${h.id}）` });
      }
    }
    return opts;
  }, [savedHosts, hostStatuses]);

  // 当前选中助手所属主机的 runtimeConfigs（严格隔离，远端未拉取时不回退本机）
  const activeRuntimeConfigs = useMemo<RuntimeView[]>(() => {
    if (selectedBotHostId === LOCAL_HOST_ID) return runtimeConfigs;
    return hostRuntimesMap[selectedBotHostId] ?? [];
  }, [selectedBotHostId, runtimeConfigs, hostRuntimesMap]);

  // 新建助手弹窗目标主机的 runtimeConfigs
  const createTargetRuntimeConfigs = useMemo<RuntimeView[]>(() => {
    if (createTargetHostId === LOCAL_HOST_ID) return runtimeConfigs;
    return hostRuntimesMap[createTargetHostId] ?? [];
  }, [createTargetHostId, runtimeConfigs, hostRuntimesMap]);

  // 汇总每个助手的飞书在线状态（仅使用目标助手所属主机的 IM 账号，避免远端混用本机状态）
  const onlineBotKeys = useMemo(() => {
    const connectedAccIds = new Set(
      activeBotChannelAccounts.filter((a) => a.status === "connected").map((a) => a.id)
    );
    const set = new Set<string>();
    if (detail && detail.config.channel_bindings.some((cb) => connectedAccIds.has(cb.account_id))) {
      set.add(makeBotKey(selectedBotHostId, detail.config.id));
    }
    return set;
  }, [activeBotChannelAccounts, detail, selectedBotHostId]);

  const filteredBots = useMemo(() => {
    if (listFilter === "room") return [];
    const q = searchQuery.trim().toLowerCase();
    if (!q) return federatedBots;
    return federatedBots.filter((entry) => {
      const b = entry.item;
      const hostLabel = resolveHostDisplayName(entry.host_id, savedHosts).toLowerCase();
      return (
        b.name.toLowerCase().includes(q) ||
        b.id.toLowerCase().includes(q) ||
        hostLabel.includes(q) ||
        b.tags.some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [federatedBots, searchQuery, listFilter, savedHosts]);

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

  // 计算当前选中助手给 ChatComposer 使用的运行时 / 模型 / 思考等级
  const effectiveRuntimeId = useMemo(() => {
    const configured = detail?.config.execution.runtime_id?.trim() ?? "";
    if (configured && activeRuntimeConfigs.some((r) => r.runtime_id === configured)) {
      return configured;
    }
    return (
      configured ||
      activeRuntimeConfigs.find((r) => r.enabled)?.runtime_id ||
      activeRuntimeConfigs[0]?.runtime_id ||
      ""
    );
  }, [detail?.config.execution.runtime_id, activeRuntimeConfigs]);

  const effectiveRuntimeObj = useMemo(
    () => activeRuntimeConfigs.find((r) => r.runtime_id === effectiveRuntimeId) ?? null,
    [activeRuntimeConfigs, effectiveRuntimeId]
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

  // 顶栏副标题友好展示信息（运行时与模型以官方 Logo 呈现，禁止裸露原始 ID）
  const activeRuntimeLabel = effectiveRuntimeId
    ? resolveRuntimeDisplayName(activeRuntimeConfigs, effectiveRuntimeId)
    : "";
  const activeModelInfo = effectiveModelId
    ? resolveModelDisplayInfo(activeRuntimeConfigs, effectiveRuntimeId, effectiveModelId)
    : null;
  const effectiveEffortLabel = formatReasoningEffortLabel(effectiveEffort);
  const showHeaderModelBrand = Boolean(
    activeModelInfo &&
      !isSameBrandAsRuntime(effectiveRuntimeId, effectiveModelId, activeModelInfo.label)
  );

  // 切换助手时清空会话线程搜索词，避免残留过滤条件隐藏新助手线程
  useEffect(() => {
    setScopeSearch("");
  }, [selectedBotHostId, selectedBotId]);

  // 新建助手弹窗内的联动选项
  const createRtObj = useMemo(
    () => createTargetRuntimeConfigs.find((r) => r.runtime_id === newRuntime) ?? null,
    [createTargetRuntimeConfigs, newRuntime]
  );
  const createModelOptions = useMemo(
    () => [
      {
        value: "",
        label: <FollowRuntimeLabel label="跟随运行时默认模型" size={13} />,
        textLabel: "跟随运行时默认模型",
      },
      ...(createRtObj?.scan?.models ?? []).map((m) => {
        const info = resolveModelDisplayInfo(
          createTargetRuntimeConfigs,
          createRtObj?.runtime_id,
          m.id
        );
        return {
          value: m.id,
          label: (
            <ModelBrandLabel
              modelId={m.id}
              modelName={info.label}
              label={info.label}
              size={14}
              mono={!info.isFriendly}
            />
          ),
          textLabel: info.label,
        };
      }),
    ],
    [createRtObj, createTargetRuntimeConfigs]
  );
  const createEffortOptions = useMemo(() => {
    const matched = createRtObj?.scan?.models?.find((m) => m.id === newModel);
    const list =
      matched?.supported_reasoning_efforts && matched.supported_reasoning_efforts.length > 0
        ? matched.supported_reasoning_efforts
        : EFFORT_OPTIONS_FALLBACK;
    return [
      { value: "", label: "跟随默认思考等级" },
      ...list.map((eff) => ({
        value: eff,
        label: formatReasoningEffortLabel(eff),
      })),
    ];
  }, [createRtObj, newModel]);

  const activeBotKey = detail ? makeBotKey(selectedBotHostId, detail.config.id) : "";
  const activeBotScope = activeBotKey
    ? botChat.activeScopeByBot[activeBotKey] ?? DESKTOP_SCOPE
    : DESKTOP_SCOPE;
  const activeScopeKey = detail
    ? makeBotScopeKey(detail.config.id, activeBotScope, selectedBotHostId)
    : "";
  const isViewingExternalScope = activeBotScope !== DESKTOP_SCOPE;

  const activeBotTranscript = useMemo(
    () => (activeScopeKey ? botChat.transcriptsByScope[activeScopeKey] ?? [] : []),
    [activeScopeKey, botChat.transcriptsByScope]
  );

  const activeBotLiveTurn = useMemo(
    () => (activeScopeKey ? botChat.liveTurnByScope[activeScopeKey] ?? null : null),
    [activeScopeKey, botChat.liveTurnByScope]
  );

  const activeBotSending = useMemo(
    () => (activeScopeKey ? Boolean(botChat.sendingByTarget[`bot:${activeScopeKey}`]) : false),
    [activeScopeKey, botChat.sendingByTarget]
  );

  const activeRoomSending = useMemo(
    () => (roomDetail ? Boolean(botChat.sendingByTarget[`room:${roomDetail.room.id}`]) : false),
    [roomDetail, botChat.sendingByTarget]
  );

  const activeBotScopes = activeBotKey ? botChat.scopesByBot[activeBotKey] ?? [] : [];
  const extraBotScopes = useMemo(
    () => activeBotScopes.filter((s) => s.session_scope !== DESKTOP_SCOPE),
    [activeBotScopes]
  );
  const hasExtraScopes = extraBotScopes.length > 0;
  const desktopScopeSummary = useMemo(
    () =>
      activeBotScopes.find((s) => s.session_scope === DESKTOP_SCOPE) ?? {
        session_scope: DESKTOP_SCOPE,
        scope_kind: "desktop" as const,
        message_count: 0,
        last_message_at: "",
        display_name: null,
      },
    [activeBotScopes]
  );
  const activeScopeSummary = activeBotScopes.find((s) => s.session_scope === activeBotScope) ?? null;

  const renderScopeIcon = (scopeKind: string) => {
    switch (scopeKind) {
      case "desktop":
        return <Monitor size={14} strokeWidth={1.5} />;
      case "dm":
        return <MessageCircle size={14} strokeWidth={1.5} />;
      case "group":
      case "room":
        return <Users size={14} strokeWidth={1.5} />;
      case "thread":
        return <MessageSquareText size={14} strokeWidth={1.5} />;
      case "routine":
        return <Clock size={14} strokeWidth={1.5} />;
      default:
        return <MessageCircle size={14} strokeWidth={1.5} />;
    }
  };

  const handleSendBotChat = async (payload: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => {
    const text = payload.text.trim();
    if (!detail || !text) return;
    await sendBotMessageInStore({
      botId: detail.config.id,
      hostId: selectedBotHostId,
      text,
      runtimeId: effectiveRuntimeId || "default",
      modelId: effectiveModelId || null,
      targetHostId: chatTargetHostId || LOCAL_HOST_ID,
    });
  };

  const handleRunHeartbeat = async () => {
    if (!detail) return;
    try {
      await runBotHeartbeatInStore(detail.config.id, selectedBotHostId);
    } catch (e) {
      toast.err(`自检失败：${String(e)}`);
    }
  };

  const handleSendRoom = async () => {
    if (!roomDetail || !roomDraft.trim()) return;
    const roomId = roomDetail.room.id;
    const targetKey = `room:${roomId}`;
    if (botChat.sendingByTarget[targetKey]) return;
    const text = roomDraft.trim();
    setRoomDraft("");
    setTargetSending(targetKey, true);
    try {
      // 开启 asyncBots：用户消息与 👀 表情反应立刻返回上屏，Bot 回复通过流式事件实时渲染
      await api.sendRoomMessage(roomId, text, {
        senderKind: "human",
        senderId: "owner",
        triggerBots: true,
        asyncBots: true,
      });
      await loadRoomDetail(roomId);
    } catch (e) {
      toast.err(`群消息发送失败：${String(e)}`);
    } finally {
      setTargetSending(targetKey, false);
    }
  };

  const handleCreateBot = async () => {
    const id = newId.trim();
    const name = newName.trim();
    if (!id || !name) {
      toast.err("请填写助手 ID 与名称");
      return;
    }
    const targetHost = createTargetHostId || LOCAL_HOST_ID;
    const client = api.forHost(targetHost);
    try {
      const created = await client.createBot({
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
        await client.updateBotConfig({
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
      setSelectionKind("bot");
      setSelectedBotHostId(targetHost);
      setSelectedBotId(created.config.id);
      await loadList();
      toast.ok(
        `已在「${resolveHostDisplayName(targetHost, savedHosts)}」创建助手「${created.config.name}」`
      );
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
    const displayNames: Record<string, string> = {};
    for (const key of newRoomBots) {
      const found = roomMemberBots.find((b) => b.id === key);
      if (found) displayNames[key] = found.name;
    }
    try {
      const created = await api.createRoom({
        name,
        goal: newRoomGoal.trim(),
        bot_ids: newRoomBots,
        bot_display_names: displayNames,
        member_ids: newRoomMembers
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
        linked_flow_id: newRoomFlowId.trim() || null,
        external_account_id: newRoomExtAcc || null,
        max_bot_hops: Number.parseInt(newRoomMaxHops, 10) || 3,
        avatar: newRoomAvatar ?? defaultRoomMark(name),
      });
      setCreateRoomOpen(false);
      setNewRoomName("");
      setNewRoomGoal("");
      setNewRoomFlowId("");
      setNewRoomBots([]);
      setNewRoomMembers("");
      setNewRoomExtAcc("");
      setNewRoomMaxHops("3");
      setNewRoomAvatar("mark:trio");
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

  const handleOpenTomlModal = async () => {
    if (!detail) return;
    const targetHost = selectedBotHostId;
    const targetBot = detail.config.id;
    setTomlError(null);
    try {
      const view = await api.forHost(targetHost).getBotToml(targetBot);
      if (selectedBotHostIdRef.current !== targetHost || selectedBotIdRef.current !== targetBot) return;
      setTomlTarget({ hostId: targetHost, botId: targetBot });
      setTomlPath(view.path);
      setTomlDraft(view.content);
      setTomlModalOpen(true);
    } catch (e) {
      toast.err(`读取 bot.toml 失败：${String(e)}`);
    }
  };

  const handleSaveToml = async () => {
    if (!tomlTarget) return;
    setTomlSaving(true);
    setTomlError(null);
    try {
      const updated = await api
        .forHost(tomlTarget.hostId)
        .updateBotToml(tomlTarget.botId, tomlDraft);
      if (
        selectedBotHostIdRef.current === tomlTarget.hostId &&
        selectedBotIdRef.current === tomlTarget.botId
      ) {
        setDetailState({ hostId: tomlTarget.hostId, view: updated });
      }
      await loadList();
      setTomlModalOpen(false);
      setTomlTarget(null);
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
        activeBotChannelAccounts.some((a) => a.id === cb.account_id && a.status === "connected")
      )
  );

  const connectedCount = channelAccounts.filter((a) => a.status === "connected").length;

  return (
    <div className="zf-asst-shell">
      {/* 左栏：独立圆角会话列表 Sheet */}
      <Sheet className="zf-asst-sidebar" ariaLabel="助手与群聊列表">
        <SheetHeader
          leadingSlot={leadingSlot}
          left={
            <div data-tauri-drag-region style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
              <span className="zf-sheet-header-title" data-tauri-drag-region>
                {t("assistants.title")}
              </span>
              <span
                data-tauri-drag-region
                className="zf-asst-status-pill"
                title="打开桌面端时助手与 IM 通道自动运行，无需手动启动"
              >
                <span className="zf-asst-status-dot is-online" />
                <span className="zf-tabular">
                  {connectedCount > 0 ? `IM ${connectedCount}` : "在线"}
                </span>
              </span>
            </div>
          }
          right={
            <DropdownMenu
              align="end"
              trigger={({ ref, toggle, ariaProps }) => (
                <Button
                  ref={ref}
                  variant="ghost"
                  size="icon"
                  title="新建助手或协作群聊"
                  aria-label="新建助手或协作群聊"
                  onClick={toggle}
                  {...ariaProps}
                >
                  <Plus size={15} strokeWidth={1.5} />
                </Button>
              )}
              items={[
                {
                  id: "new-bot",
                  label: t("assistants.newBot"),
                  icon: <Bot size={14} strokeWidth={1.5} />,
                  onSelect: () => setCreateOpen(true),
                },
                {
                  id: "new-room",
                  label: t("assistants.newRoom"),
                  icon: <Users size={14} strokeWidth={1.5} />,
                  onSelect: () => setCreateRoomOpen(true),
                },
              ]}
            />
          }
        />
        <div className="zf-asst-sidebar-top">
          <Input
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("assistants.searchPlaceholder")}
          />
          <div className="zf-asst-filter-tabs" role="tablist" aria-label={t("assistants.title")}>
            {(
              [
                { id: "all", label: t("common.all") },
                { id: "bot", label: t("assistants.tabBots") },
                { id: "room", label: t("assistants.tabRooms") },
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
          {botHostErrors.length > 0 && (
            <div style={{ padding: "0 2px 6px" }}>
              <FederatedErrorsBanner
                hostErrors={botHostErrors}
                onRetry={() => void loadList()}
              />
            </div>
          )}

          {filteredBots.map((entry) => {
            const b = entry.item;
            const hostId = entry.host_id;
            const botKey = makeBotKey(hostId, b.id);
            const hostRts = hostId === LOCAL_HOST_ID ? runtimeConfigs : hostRuntimesMap[hostId] ?? [];
            const active =
              selectionKind === "bot" &&
              selectedBotHostId === hostId &&
              b.id === selectedBotId;
            const rtLabel = b.runtime_id
              ? resolveRuntimeDisplayName(hostRts, b.runtime_id)
              : "";
            const modelInfo = b.model
              ? resolveModelDisplayInfo(hostRts, b.runtime_id, b.model)
              : null;
            const fallbackSubParts = [rtLabel, modelInfo?.label].filter(Boolean);
            const fallbackSub =
              fallbackSubParts.length > 0 ? fallbackSubParts.join(" · ") : "自动选择运行时与模型";
            const summary = botChat.botSummaryById[botKey];
            const unreadCount = summary?.count ?? 0;
            const previewText = summary?.latestText || fallbackSub;
            const subTitle =
              summary?.latestText
                ? summary.latestText
                : modelInfo?.tooltip
                  ? `${rtLabel || "自动运行时"} · ${modelInfo.tooltip}`
                  : fallbackSub;
            const timeText = formatConvTime(summary?.latestAt);
            const isOnline = onlineBotKeys.has(botKey);
            const isWorking = isBotWorking(botChat, b.id, hostId);
            return (
              <button
                key={`bot:${botKey}`}
                type="button"
                className={`zf-asst-conv-item ${active ? "is-active" : ""}`.trim()}
                onClick={() => {
                  if (hostId !== selectedBotHostId || b.id !== selectedBotId) {
                    setDetailState(null);
                    setBotChannelState(null);
                    setActions([]);
                    setAuditLogs([]);
                    setChatTargetHostId(LOCAL_HOST_ID);
                  }
                  setSelectionKind("bot");
                  setSelectedBotHostId(hostId);
                  setSelectedBotId(b.id);
                  markBotScopeRead(b.id, undefined, hostId);
                }}
              >
                <div className="zf-asst-avatar-wrap">
                  <BotAvatar
                    botId={botKey}
                    avatar={b.avatar}
                    size={36}
                    online={isOnline}
                    disabled={!b.enabled}
                    title={b.name}
                  />
                  {unreadCount > 0 && (
                    <span
                      className="zf-unread-badge zf-tabular"
                      aria-label={`${unreadCount} 条未读消息`}
                      title={`${unreadCount} 条未读消息`}
                    >
                      {formatUnreadCount(unreadCount)}
                    </span>
                  )}
                </div>
                <div className="zf-asst-conv-main">
                  <div className="zf-asst-conv-row">
                    <span className="zf-asst-conv-name">{b.name}</span>
                    {!b.enabled ? (
                      <span className="zf-asst-conv-tag">已停用</span>
                    ) : isWorking ? (
                      <span className="zf-asst-conv-tag">思考中…</span>
                    ) : timeText ? (
                      <span className="zf-asst-conv-time zf-tabular">{timeText}</span>
                    ) : null}
                  </div>
                  <div className="zf-asst-conv-sub-row">
                    <span className="zf-asst-conv-sub" title={subTitle}>
                      {previewText}
                    </span>
                    {hostId !== LOCAL_HOST_ID && <HostSourceBadge hostId={hostId} />}
                  </div>
                </div>
              </button>
            );
          })}

          {filteredRooms.map((r) => {
            const active = selectionKind === "room" && r.id === selectedRoomId;
            const summary = botChat.roomSummaryById[r.id];
            const unreadCount = summary?.count ?? 0;
            const hasMentionMe = Boolean(summary?.hasMentionMe);
            const timeText = formatConvTime(summary?.latestAt);
            const previewText =
              summary?.latestText ||
              r.blackboard.goal ||
              `协作群聊 · 上限 ${r.max_bot_hops} 跳`;
            return (
              <button
                key={`room:${r.id}`}
                type="button"
                className={`zf-asst-conv-item ${active ? "is-active" : ""}`.trim()}
                onClick={() => {
                  setSelectionKind("room");
                  setSelectedRoomId(r.id);
                  markRoomRead(r.id);
                }}
              >
                <div className="zf-asst-avatar-wrap">
                  <RoomAvatar roomId={r.id} avatar={r.avatar} size={36} title={r.name} />
                  {unreadCount > 0 && (
                    <span
                      className="zf-unread-badge zf-tabular"
                      aria-label={
                        hasMentionMe
                          ? `${unreadCount} 条未读消息，有人 @ 了你`
                          : `${unreadCount} 条未读消息`
                      }
                      title={
                        hasMentionMe
                          ? `${unreadCount} 条未读消息（有人 @ 了你）`
                          : `${unreadCount} 条未读消息`
                      }
                    >
                      {formatUnreadCount(unreadCount)}
                    </span>
                  )}
                </div>
                <div className="zf-asst-conv-main">
                  <div className="zf-asst-conv-row">
                    <span className="zf-asst-conv-name">{r.name}</span>
                    {timeText ? (
                      <span className="zf-asst-conv-time zf-tabular">{timeText}</span>
                    ) : (
                      <span className="zf-asst-conv-tag">
                        {r.external_chat_id ? "飞书群" : "群聊"}
                      </span>
                    )}
                  </div>
                  <div className="zf-asst-conv-sub" title={previewText}>
                    {hasMentionMe && (
                      <span className="zf-asst-conv-at-flag">[有人@我] </span>
                    )}
                    {previewText}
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
      </Sheet>

      {/* 主舞台：独立圆角聊天 Sheet */}
      <Sheet className="zf-asst-stage" ariaLabel="助手对话">
        {selectionKind === "room" ? (
          !roomDetail ? (
            <>
              <SheetHeader reserveWindowControls borderless />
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
            </>
          ) : (
            <>
              <SheetHeader
                reserveWindowControls
                left={
                  <div className="zf-asst-stage-identity" data-tauri-drag-region>
                    <RoomAvatar
                      roomId={roomDetail.room.id}
                      avatar={roomDetail.room.avatar}
                      size={24}
                      title={roomDetail.room.name}
                    />
                    <span className="zf-sheet-header-title">{roomDetail.room.name}</span>
                    <span className="zf-sheet-header-subtitle zf-tabular">
                      {buildDirectoryFromRoomDetail(roomDetail, roomMemberBots).length} 名成员
                      {roomDetail.room.external_chat_id ? " · 已桥接飞书" : ""}
                      {roomDetail.room.blackboard.goal
                        ? ` · ${roomDetail.room.blackboard.goal}`
                        : ""}
                    </span>
                  </div>
                }
                right={
                  <Button
                    variant="ghost"
                    size="icon"
                    title="群聊信息与黑板"
                    aria-label="群聊信息与黑板"
                    onClick={() => setDrawerOpen(true)}
                  >
                    <Settings2 size={15} strokeWidth={1.5} />
                  </Button>
                }
              />
              <RoomChatStage
                roomDetail={roomDetail}
                bots={roomMemberBots}
                draft={roomDraft}
                sending={activeRoomSending}
                liveStreams={Object.values(botChat.roomStreamsByRoom[roomDetail.room.id] ?? {})}
                onDraftChange={setRoomDraft}
                onSend={() => void handleSendRoom()}
              />
            </>
          )
        ) : !detail ? (
          <>
            <SheetHeader reserveWindowControls borderless />
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
              {botLoadError ? (
                <EmptyState
                  icon={<WifiOff size={22} strokeWidth={1.5} />}
                  title="无法连接该助手所在主机"
                  description={`${resolveHostDisplayName(selectedBotHostId, savedHosts)}：${botLoadError}`}
                  action={
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => {
                        if (selectedBotId) {
                          void loadBotDetail(selectedBotHostId, selectedBotId);
                        }
                      }}
                    >
                      重试加载
                    </Button>
                  }
                />
              ) : (
                <EmptyState
                  icon={<Bot size={22} strokeWidth={1.5} />}
                  title={t("assistants.emptySelect")}
                  action={
                    <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
                      <Plus size={13} strokeWidth={1.5} /> {t("assistants.newBot")}
                    </Button>
                  }
                />
              )}
            </div>
          </>
        ) : (
          <>
            <SheetHeader
              reserveWindowControls
              left={
                <div className="zf-asst-stage-identity" data-tauri-drag-region>
                  {hasExtraScopes && (
                    <Button
                      variant="ghost"
                      size="icon"
                      className={`zf-asst-scope-header-toggle ${scopePaneOpen ? "is-active" : ""}`.trim()}
                      title={
                        scopePaneOpen
                          ? `${t("assistants.collapseThreads")} (${extraBotScopes.length + 1})`
                          : `${t("assistants.expandThreads")} (${extraBotScopes.length + 1})`
                      }
                      aria-label={
                        scopePaneOpen
                          ? t("assistants.collapseThreads")
                          : t("assistants.expandThreads")
                      }
                      aria-expanded={scopePaneOpen}
                      onClick={() => setScopePaneOpen((v) => !v)}
                    >
                      {scopePaneOpen ? (
                        <PanelLeftClose size={16} strokeWidth={1.5} />
                      ) : (
                        <PanelLeftOpen size={16} strokeWidth={1.5} />
                      )}
                      {!scopePaneOpen &&
                        extraBotScopes.some(
                          (s) =>
                            (botChat.botUnreadByScope[
                              makeBotScopeKey(detail.config.id, s.session_scope, selectedBotHostId)
                            ] ?? 0) > 0
                        ) && <span className="zf-asst-scope-reopen-dot" aria-hidden="true" />}
                    </Button>
                  )}
                  <BotAvatar
                    botId={activeBotKey || detail.config.id}
                    avatar={detail.config.avatar}
                    size={24}
                    online={boundAccountConnected}
                    title={detail.config.name}
                  />
                  <span className="zf-sheet-header-title">{detail.config.name}</span>
                  {selectedBotHostId !== LOCAL_HOST_ID && (
                    <HostSourceBadge hostId={selectedBotHostId} alwaysShow />
                  )}
                  <span
                    className="zf-asst-header-runtime"
                    title={[
                      activeRuntimeLabel || undefined,
                      activeModelInfo?.tooltip,
                      effectiveEffortLabel || undefined,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  >
                    {effectiveRuntimeId && (
                      <RuntimeBrandIcon
                        runtimeId={effectiveRuntimeId}
                        size={13}
                        className="zf-asst-header-runtime-icon"
                      />
                    )}
                    {showHeaderModelBrand && (
                      <ModelBrandIcon
                        modelId={effectiveModelId}
                        modelName={activeModelInfo?.label}
                        size={13}
                        className="zf-asst-header-runtime-icon"
                      />
                    )}
                    {activeModelInfo && <span>{activeModelInfo.label}</span>}
                    {effectiveEffortLabel && (
                      <span>
                        {activeModelInfo ? `· ${effectiveEffortLabel}` : effectiveEffortLabel}
                      </span>
                    )}
                    {boundAccountConnected && <span>· {t("assistants.imOnline")}</span>}
                  </span>
                </div>
              }
              right={
                <>
                  <Button
                    variant="ghost"
                    size="icon"
                    title="执行一次周期自检"
                    aria-label="执行一次周期自检"
                    disabled={activeBotSending}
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
                </>
              }
            />

            <div
              className={`zf-asst-stage-body ${
                !hasExtraScopes
                  ? "is-no-scopes"
                  : !scopePaneOpen
                    ? "is-scope-collapsed"
                    : ""
              }`.trim()}
            >
              {/* 可收起纵向会话线程面板：与主侧栏同源网格滑入滑出动效，收起时内容不挤压 */}
              {hasExtraScopes && (() => {
                const allScopes = [desktopScopeSummary, ...extraBotScopes];
                const needle = scopeSearch.trim().toLowerCase();
                const visibleScopes = needle
                  ? allScopes.filter((s) => {
                      const label = formatBotScopeLabel(s, channelPlugins).toLowerCase();
                      const sub = formatBotScopeSubtitle(s, channelPlugins).toLowerCase();
                      return (
                        label.includes(needle) ||
                        sub.includes(needle) ||
                        s.session_scope.toLowerCase().includes(needle)
                      );
                    })
                  : allScopes;
                return (
                  <nav
                    className={`zf-asst-scope-pane ${scopePaneOpen ? "" : "is-collapsed"}`.trim()}
                    aria-label={t("assistants.threads")}
                    aria-hidden={!scopePaneOpen || undefined}
                  >
                    <div className="zf-asst-scope-pane-inner">
                      <div className="zf-asst-scope-pane-head">
                        <span className="zf-asst-scope-pane-title">
                          <span>{t("assistants.threads")}</span>
                          <span className="zf-tabular zf-asst-scope-pane-count">
                            {allScopes.length}
                          </span>
                        </span>
                      </div>

                      {allScopes.length >= 6 && (
                        <div className="zf-asst-scope-search">
                          <Input
                            leftIcon={<Search size={12} strokeWidth={1.5} />}
                            value={scopeSearch}
                            tabIndex={scopePaneOpen ? undefined : -1}
                            onChange={(e) => setScopeSearch(e.target.value)}
                            placeholder={t("assistants.searchThreads")}
                            aria-label={t("assistants.searchThreads")}
                          />
                        </div>
                      )}

                      <div className="zf-asst-scope-list">
                        {visibleScopes.length === 0 ? (
                          <div className="zf-asst-scope-empty">{t("nav.noMatchingSessions")}</div>
                        ) : (
                          visibleScopes.map((s) => {
                            const isActive = activeBotScope === s.session_scope;
                            const isWorking = isBotScopeWorking(
                              botChat,
                              detail.config.id,
                              s.session_scope,
                              selectedBotHostId
                            );
                            const scopeUnread =
                              botChat.botUnreadByScope[
                                makeBotScopeKey(detail.config.id, s.session_scope, selectedBotHostId)
                              ] ?? 0;
                            const label = formatBotScopeLabel(s, channelPlugins);
                            const subLabel = formatBotScopeSubtitle(s, channelPlugins);
                            const subText =
                              s.message_count > 0 ? `${subLabel} · ${s.message_count} 条` : subLabel;
                            return (
                              <button
                                key={s.session_scope}
                                type="button"
                                tabIndex={scopePaneOpen ? undefined : -1}
                                className={`zf-asst-scope-item ${isActive ? "is-active" : ""}`.trim()}
                                aria-current={isActive ? "true" : undefined}
                                title={`${label} — ${subText}`}
                                onClick={() =>
                                  setBotActiveScope(
                                    detail.config.id,
                                    s.session_scope,
                                    selectedBotHostId
                                  )
                                }
                              >
                                <span className="zf-asst-scope-icon">
                                  {renderScopeIcon(s.scope_kind)}
                                </span>
                                <div className="zf-asst-scope-main">
                                  <div className="zf-asst-scope-title-row">
                                    <span className="zf-asst-scope-title">{label}</span>
                                    {scopeUnread > 0 ? (
                                      <span
                                        className="zf-unread-badge is-inline is-sm zf-tabular"
                                        aria-label={`${scopeUnread} 条未读`}
                                      >
                                        {formatUnreadCount(scopeUnread)}
                                      </span>
                                    ) : isWorking ? (
                                      <span
                                        className="zf-asst-scope-working-dot"
                                        aria-label="思考中"
                                        title="思考中…"
                                      />
                                    ) : null}
                                  </div>
                                  <span className="zf-asst-scope-sub zf-tabular">{subText}</span>
                                </div>
                              </button>
                            );
                          })
                        )}
                      </div>
                    </div>
                  </nav>
                );
              })()}

              <div className="zf-asst-stage-chat">
                {/* 1v1 时间线直接复用 ZeroFlow 原生 MessagesTimeline */}
                <div className="zf-asst-direct-timeline">
                  <MessagesTimeline
                    items={activeBotTranscript}
                    liveTurn={activeBotLiveTurn}
                    emptyTitle={
                      isViewingExternalScope
                        ? "该会话线程暂无消息"
                        : `向「${detail.config.name}」发送消息开始对话`
                    }
                    runtimeConfigs={activeRuntimeConfigs}
                  />
                </div>

                {/* 桌面端显示完整 ChatComposer；查看外部 IM / 例程会话线程时显示克制的实时同步提示与返回按钮 */}
                {isViewingExternalScope ? (
                  <div className="zf-asst-direct-composer">
                    <div className="zf-asst-external-banner">
                      <span className="zf-asst-external-banner-text">
                        正在查看{" "}
                        <strong className="zf-asst-external-banner-strong">
                          {activeScopeSummary
                            ? formatBotScopeLabel(activeScopeSummary, channelPlugins)
                            : activeBotScope}
                        </strong>{" "}
                        · 自动同步
                      </span>
                      <Button
                        variant="secondary"
                        size="sm"
                        style={{ flexShrink: 0 }}
                        onClick={() =>
                          setBotActiveScope(detail.config.id, DESKTOP_SCOPE, selectedBotHostId)
                        }
                      >
                        回到桌面端
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="zf-asst-direct-composer">
                    <ChatComposer
                      runtimeConfigs={activeRuntimeConfigs}
                      selectedRuntimeId={effectiveRuntimeId}
                      selectedModelId={effectiveModelId}
                      selectedEffort={effectiveEffort}
                      hideModelPicker
                      hostMentions={hostMentionOptions}
                      selectedTargetHostId={chatTargetHostId}
                      onSelectTargetHost={setChatTargetHostId}
                      onSend={handleSendBotChat}
                      isBusy={activeBotSending}
                      draftKey={`bot:${makeBotKey(selectedBotHostId, detail.config.id)}`}
                    />
                  </div>
                )}
              </div>
            </div>
          </>
        )}
      </Sheet>

      {/* 助手配置大弹窗（Antigravity 风格纵向标签页）或 群聊信息抽屉 */}
      {selectionKind === "room" ? (
        <RoomInfoDrawer
          open={drawerOpen}
          onClose={() => setDrawerOpen(false)}
          roomDetail={roomDetail}
          bots={roomMemberBots}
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
          hostId={selectedBotHostId}
          hostName={resolveHostDisplayName(selectedBotHostId, savedHosts)}
          detail={detail}
          runtimeConfigs={activeRuntimeConfigs}
          channelPlugins={activeBotChannelPlugins}
          channelAccounts={activeBotChannelAccounts}
          actions={actions}
          auditLogs={auditLogs}
          onOpenChannelSettings={onOpenChannelSettings}
          onDetailChange={(next) => {
            const targetHost = selectedBotHostId;
            if (
              selectedBotHostIdRef.current !== targetHost ||
              selectedBotIdRef.current !== next.config.id
            ) {
              return;
            }
            setDetailState({ hostId: targetHost, view: next });
          }}
          onRefreshList={loadList}
          onRefreshActions={refreshActions}
          onRefreshAudit={refreshAudit}
          onRunHeartbeat={() => void handleRunHeartbeat()}
          onCloneBot={() => {
            if (!detail) return;
            const newBotId = `${detail.config.id}-copy`;
            void api
              .forHost(selectedBotHostId)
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
              .forHost(selectedBotHostId)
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

      {/* 新建助手弹窗（支持直接指定运行时 / 模型 / 思考等级） */}
      <Modal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="新建助手"
        size="lg"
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
          <BotAvatarEditor
            botId={newId || "new-bot"}
            title={newName.trim() || "当前头像"}
            avatar={newAvatar || null}
            onChange={(avatar) => setNewAvatar(avatar ?? "")}
          />
          <div className="zf-asst-field-grid-2">
            <Field label="助手 ID" hint="字母、数字、连字符">
              <Input value={newId} onChange={(e) => setNewId(e.target.value)} placeholder="my-helper" />
            </Field>
            <Field label="显示名称">
              <Input value={newName} onChange={(e) => setNewName(e.target.value)} placeholder="项目协调助手" />
            </Field>
          </div>
          {onlineHostCreateOptions.length > 1 && (
            <Field label="创建所在主机">
              <Select
                value={createTargetHostId}
                onValueChange={(nextHost) => {
                  setCreateTargetHostId(nextHost);
                  setNewRuntime("");
                  setNewModel("");
                  setNewEffort("");
                  if (nextHost !== LOCAL_HOST_ID) {
                    void ensureHostRuntimes(nextHost);
                  }
                }}
                options={onlineHostCreateOptions}
              />
            </Field>
          )}
          <Field label="简介">
            <Input value={newDesc} onChange={(e) => setNewDesc(e.target.value)} placeholder="简述职责" />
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
                {
                  value: "",
                  label: <FollowRuntimeLabel label="自动选择已启用运行时" size={13} />,
                  textLabel: "自动选择已启用运行时",
                },
                ...createTargetRuntimeConfigs.map((r) => {
                  const displayName = resolveRuntimeDisplayName(
                    createTargetRuntimeConfigs,
                    r.runtime_id
                  );
                  return {
                    value: r.runtime_id,
                    label: (
                      <RuntimeBrandLabel
                        runtimeId={r.runtime_id}
                        label={displayName}
                        size={14}
                      />
                    ),
                    textLabel: displayName,
                  };
                }),
              ]}
            />
          </Field>
          <div className="zf-asst-field-grid-2">
            <Field label="模型">
              <Select value={newModel} onValueChange={setNewModel} options={createModelOptions} />
            </Field>
            <Field label="思考等级">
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
        size="lg"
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
          <BotAvatarEditor
            subject="room"
            botId={newRoomName.trim() || "new-room"}
            title={newRoomName.trim() || "群聊头像"}
            avatar={newRoomAvatar}
            onChange={setNewRoomAvatar}
          />
          <Field label="群聊名称">
            <Input
              value={newRoomName}
              onChange={(e) => setNewRoomName(e.target.value)}
              placeholder="群聊名称"
            />
          </Field>
          <Field label="群目标">
            <Input
              value={newRoomGoal}
              onChange={(e) => setNewRoomGoal(e.target.value)}
              placeholder="协作目标"
            />
          </Field>
          <Field label="邀请助手（至少 1 个，支持跨机成员）">
            <div className="zf-asst-host-group-list">
              {groupedBotsByHost.map(([hostId, entries]) => (
                <div key={hostId} className="zf-asst-host-group">
                  {groupedBotsByHost.length > 1 && (
                    <div className="zf-asst-host-group-label">
                      {resolveHostDisplayName(hostId, savedHosts)}
                    </div>
                  )}
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {entries.map((entry) => {
                      const memberKey =
                        hostId === LOCAL_HOST_ID
                          ? entry.item.id
                          : makeBotKey(hostId, entry.item.id);
                      const selected = newRoomBots.includes(memberKey);
                      return (
                        <Button
                          key={memberKey}
                          variant={selected ? "primary" : "secondary"}
                          size="sm"
                          onClick={() =>
                            setNewRoomBots((prev) =>
                              selected
                                ? prev.filter((x) => x !== memberKey)
                                : [...prev, memberKey]
                            )
                          }
                        >
                          {entry.item.name}
                        </Button>
                      );
                    })}
                  </div>
                </div>
              ))}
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
    </div>
  );
}

import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Activity,
  Archive,
  ArrowRightLeft,
  Bot,
  Check,
  Copy,
  FileCode2,
  HeartPulse,
  Link2,
  MessageSquare,
  PanelRightClose,
  PanelRightOpen,
  Pencil,
  Plus,
  Power,
  Send,
  ServerCog,
  ShieldCheck,
  Sparkles,
  Trash2,
  UserPlus,
  Users,
} from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  Select,
  Tabs,
  Textarea,
  TitlebarPortal,
  toast,
} from "../components/ui";
import type {
  ActionItemRecord,
  AutonomyDecision,
  BotAuditLogRecord,
  BotAutonomyConfig,
  BotConfig,
  BotDetailView,
  BotSummaryRecord,
  BotWorkflowBindingMode,
  ChannelAccountRecord,
  CollaborationRoomRecord,
  DaemonServiceInstallDto,
  DaemonStatusDto,
  RoomDetailView,
  RuntimeView,
  WorkflowOptimizationReportDto,
} from "../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";

interface Props {
  runtimeConfigs: RuntimeView[];
}

type SelectionKind = "bot" | "room";
type InspectorTab = "mode" | "actions" | "bindings" | "memory" | "audit";

type EditableAutonomyKey = Exclude<
  keyof BotAutonomyConfig,
  "delete_resources" | "custom"
>;

const AUTONOMY_ACTION_ROWS: Array<{ key: EditableAutonomyKey; label: string }> = [
  { key: "start_workflow", label: "发起工作流" },
  { key: "steer_workflow", label: "调控运行中流" },
  { key: "submit_approval", label: "提交审批决策" },
  { key: "propose_workflow_edit", label: "生成工作流优化草案" },
  { key: "publish_workflow_edit", label: "发布工作流变更" },
  { key: "create_external_group", label: "拉起外部飞书群" },
  { key: "send_external_message", label: "向外部通道发消息" },
  { key: "delegate_to_bot", label: "向其他助手委托任务" },
];

const AUTONOMY_DECISION_OPTIONS: Array<{ value: AutonomyDecision; label: string }> = [
  { value: "allow", label: "自动允许" },
  { value: "confirm", label: "需人工确认" },
  { value: "deny", label: "禁止" },
];

interface LocalChatMsg {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  meta?: string;
}

/**
 * ZeroFlow v8.0「助手（Assistants）」一级全贴边无缝工作台视图：
 * - 零写死角色枚举：用户可自由创建、克隆、启停、删除任意数量 Bot；
 * - 左栏同时管理自定义助手与协作群聊（支持站内多 Bot 群与真实拉起飞书群双向桥接）；
 * - 选中群聊时支持群内 @bot_id 点名、群共享黑板、邀请成员与受 max_bot_hops 保护的 Bot 委托。
 */
export function AssistantsView({ runtimeConfigs }: Props) {
  const [daemon, setDaemon] = useState<DaemonStatusDto | null>(null);
  const [bots, setBots] = useState<BotSummaryRecord[]>([]);
  const [rooms, setRooms] = useState<CollaborationRoomRecord[]>([]);
  const [channelAccounts, setChannelAccounts] = useState<ChannelAccountRecord[]>([]);

  const [selectionKind, setSelectionKind] = useState<SelectionKind>("bot");
  const [selectedBotId, setSelectedBotId] = useState<string | null>(null);
  const [selectedRoomId, setSelectedRoomId] = useState<string | null>(null);
  const [detail, setDetail] = useState<BotDetailView | null>(null);
  const [roomDetail, setRoomDetail] = useState<RoomDetailView | null>(null);
  const [actions, setActions] = useState<ActionItemRecord[]>([]);

  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("mode");
  const [tagFilter, setTagFilter] = useState("");
  const [messagesByBot, setMessagesByBot] = useState<Record<string, LocalChatMsg[]>>({});
  const [draft, setDraft] = useState("");
  const [roomDraft, setRoomDraft] = useState("");
  const [sending, setSending] = useState(false);

  // 记忆编辑状态
  const [selectedMemFile, setSelectedMemFile] = useState("SOUL.md");
  const [memContent, setMemContent] = useState("");
  const [memSaving, setMemSaving] = useState(false);

  // M4: 工作流优化体检、审计日志与 Daemon 启停
  const [auditLogs, setAuditLogs] = useState<BotAuditLogRecord[]>([]);
  const [optWfId, setOptWfId] = useState("demo-workflow");
  const [optInstruction, setOptInstruction] = useState("");
  const [optBusy, setOptBusy] = useState(false);
  const [optReport, setOptReport] = useState<WorkflowOptimizationReportDto | null>(null);
  const [daemonBusy, setDaemonBusy] = useState(false);

  // 新建助手弹窗
  const [createOpen, setCreateOpen] = useState(false);
  const [newId, setNewId] = useState("");
  const [newName, setNewName] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newTags, setNewTags] = useState("");
  const [newRuntime, setNewRuntime] = useState("");

  // 新建协作群聊 / 拉飞书群弹窗
  const [createRoomOpen, setCreateRoomOpen] = useState(false);
  const [newRoomName, setNewRoomName] = useState("");
  const [newRoomGoal, setNewRoomGoal] = useState("");
  const [newRoomFlowId, setNewRoomFlowId] = useState("");
  const [newRoomBots, setNewRoomBots] = useState<string[]>([]);
  const [newRoomMembers, setNewRoomMembers] = useState("");
  const [newRoomExtAcc, setNewRoomExtAcc] = useState("");
  const [newRoomMaxHops, setNewRoomMaxHops] = useState("3");

  // 群聊右栏操作（邀请 Bot / 快捷委托）
  const [inviteBotId, setInviteBotId] = useState("");
  const [delegateFrom, setDelegateFrom] = useState("");
  const [delegateTo, setDelegateTo] = useState("");
  const [delegateBrief, setDelegateBrief] = useState("");

  // 快捷新增行动项 / 工作流绑定 / 通道绑定
  const [newActionTitle, setNewActionTitle] = useState("");
  const [bindWfId, setBindWfId] = useState("*");
  const [bindWfMode, setBindWfMode] = useState<BotWorkflowBindingMode>("supervisor");
  const [bindNotifyTarget, setBindNotifyTarget] = useState("");
  const [bindChAccount, setBindChAccount] = useState("");

  // 阶段 5：定时例程 / 事件触发器表单与 bot.toml 原始编辑 Modal
  const [newRoutineCron, setNewRoutineCron] = useState("0 18 * * 5");
  const [newRoutinePrompt, setNewRoutinePrompt] = useState("");
  const [newRoutineTarget, setNewRoutineTarget] = useState("");
  const [newTriggerEvents, setNewTriggerEvents] = useState("approval-updated, flow-updated");
  const [newTriggerCooldown, setNewTriggerCooldown] = useState("60");
  const [newTriggerPrompt, setNewTriggerPrompt] = useState("");
  const [configSaving, setConfigSaving] = useState(false);
  const [tomlModalOpen, setTomlModalOpen] = useState(false);
  const [tomlPath, setTomlPath] = useState("");
  const [tomlDraft, setTomlDraft] = useState("");
  const [tomlError, setTomlError] = useState<string | null>(null);
  const [tomlSaving, setTomlSaving] = useState(false);

  // 阶段 7：窄屏响应式折叠、群共享黑板在线编辑与开机自启服务弹窗
  const [viewportWidth, setViewportWidth] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth : 1440
  );
  const [inspectorOpen, setInspectorOpen] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth >= 1040 : true
  );
  const [editingBlackboard, setEditingBlackboard] = useState(false);
  const [bbGoalDraft, setBbGoalDraft] = useState("");
  const [bbFlowsDraft, setBbFlowsDraft] = useState("");
  const [bbNotesDraft, setBbNotesDraft] = useState("");
  const [bbSaving, setBbSaving] = useState(false);
  const [serviceModalOpen, setServiceModalOpen] = useState(false);
  const [serviceBusy, setServiceBusy] = useState(false);
  const [serviceInfo, setServiceInfo] = useState<DaemonServiceInstallDto | null>(null);

  useEffect(() => {
    const onResize = () => {
      const w = window.innerWidth;
      setViewportWidth((prev) => {
        // 从宽屏跨入窄屏（<1040px）时自动折叠右栏，防止挤压中栏对话区
        if (prev >= 1040 && w < 1040) {
          setInspectorOpen(false);
        }
        return w;
      });
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  useEffect(() => {
    // 切换群聊时重置黑板编辑态
    setEditingBlackboard(false);
  }, [selectedRoomId]);

  const loadList = useCallback(async () => {
    try {
      const [ds, botList, roomList, accs] = await Promise.all([
        api.daemonStatus(),
        api.listBots(),
        api.listRooms(false),
        api.listChannelAccounts(),
      ]);
      setDaemon(ds);
      setBots(botList);
      setRooms(roomList);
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
      const [d, acts] = await Promise.all([
        api.showBot(botId),
        api.listActionItems({ active_only: false }),
      ]);
      setDetail(d);
      setActions(acts);
    } catch (e) {
      toast.err(`读取助手详情失败：${String(e)}`);
    }
  }, []);

  const loadRoomDetail = useCallback(async (roomId: string) => {
    try {
      const d = await api.showRoom(roomId);
      setRoomDetail(d);
      const roomBotIds = d.members.filter((m) => m.member_kind === "bot").map((m) => m.member_id);
      if (roomBotIds.length >= 1) {
        setDelegateFrom((prev) => (prev && roomBotIds.includes(prev) ? prev : roomBotIds[0]));
      }
      if (roomBotIds.length >= 2) {
        setDelegateTo((prev) => (prev && roomBotIds.includes(prev) ? prev : roomBotIds[1]));
      } else if (roomBotIds.length === 1) {
        setDelegateTo(roomBotIds[0]);
      }
    } catch (e) {
      toast.err(`读取群聊详情失败：${String(e)}`);
    }
  }, []);

  const loadMemory = useCallback(async (botId: string, file: string) => {
    try {
      const content = await api.readBotMemoryFile(botId, file);
      setMemContent(content);
    } catch {
      setMemContent("");
    }
  }, []);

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

  useEffect(() => {
    if (selectionKind === "bot" && selectedBotId && inspectorTab === "memory") {
      void loadMemory(selectedBotId, selectedMemFile);
    }
  }, [selectionKind, selectedBotId, selectedMemFile, inspectorTab, loadMemory]);

  useEffect(() => {
    if (selectionKind === "bot" && selectedBotId && inspectorTab === "audit") {
      void api
        .listBotAuditLogs(selectedBotId, 30)
        .then(setAuditLogs)
        .catch(() => setAuditLogs([]));
    }
  }, [selectionKind, selectedBotId, inspectorTab]);

  const filteredBots = useMemo(() => {
    const q = tagFilter.trim().toLowerCase();
    if (!q) return bots;
    return bots.filter(
      (b) =>
        b.id.toLowerCase().includes(q) ||
        b.name.toLowerCase().includes(q) ||
        b.tags.some((t) => t.toLowerCase().includes(q))
    );
  }, [bots, tagFilter]);

  const filteredRooms = useMemo(() => {
    const q = tagFilter.trim().toLowerCase();
    if (!q) return rooms;
    return rooms.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.blackboard.goal.toLowerCase().includes(q) ||
        (r.external_chat_id ?? "").toLowerCase().includes(q)
    );
  }, [rooms, tagFilter]);

  const runtimeOptions = useMemo(() => {
    return [
      { value: "", label: "自动选择已启用运行时" },
      ...runtimeConfigs.map((r) => ({
        value: r.runtime_id,
        label: r.display_name || r.runtime_id,
      })),
    ];
  }, [runtimeConfigs]);

  const currentMessages = selectedBotId ? messagesByBot[selectedBotId] ?? [] : [];

  const handleCreateBot = async () => {
    if (!newId.trim() || !newName.trim()) {
      toast.err("请填写助手 ID 与名称");
      return;
    }
    try {
      const tags = newTags
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const created = await api.createBot({
        id: newId.trim(),
        name: newName.trim(),
        description: newDesc.trim(),
        tags,
        runtime_id: newRuntime || null,
      });
      toast.ok(`已创建助手「${created.config.name}」`);
      setCreateOpen(false);
      setNewId("");
      setNewName("");
      setNewDesc("");
      setNewTags("");
      setNewRuntime("");
      await loadList();
      setSelectionKind("bot");
      setSelectedBotId(created.config.id);
    } catch (e) {
      toast.err(`创建失败：${String(e)}`);
    }
  };

  const handleCreateRoom = async () => {
    if (!newRoomName.trim()) {
      toast.err("请填写群聊名称");
      return;
    }
    if (newRoomBots.length === 0) {
      toast.err("请至少选择一个助手加入群聊");
      return;
    }
    try {
      const memberIds = newRoomMembers
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      const maxHops = Number.parseInt(newRoomMaxHops, 10);
      const created = await api.createRoom({
        name: newRoomName.trim(),
        goal: newRoomGoal.trim(),
        bot_ids: newRoomBots,
        member_ids: memberIds,
        primary_bot_id: newRoomBots[0],
        linked_flow_id: newRoomFlowId.trim() || null,
        external_account_id: newRoomExtAcc || null,
        max_bot_hops: Number.isFinite(maxHops) && maxHops > 0 ? maxHops : 3,
      });
      toast.ok(
        created.room.external_chat_id
          ? `已拉起飞书协作群「${created.room.name}」`
          : `已创建站内协作群「${created.room.name}」`
      );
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
    } catch (e) {
      toast.err(`创建群聊失败：${String(e)}`);
    }
  };

  const handleToggleRoomBot = (botId: string) => {
    setNewRoomBots((prev) =>
      prev.includes(botId) ? prev.filter((id) => id !== botId) : [...prev, botId]
    );
  };

  const handleSendBot = async () => {
    if (!selectedBotId || !draft.trim() || sending) return;
    const text = draft.trim();
    setDraft("");
    setSending(true);
    setMessagesByBot((prev) => ({
      ...prev,
      [selectedBotId]: [
        ...(prev[selectedBotId] ?? []),
        { id: `u-${Date.now()}`, role: "user", content: text },
      ],
    }));
    try {
      const resp = await api.chatWithBot({
        bot_id: selectedBotId,
        message: text,
        session_scope: `desktop:${selectedBotId}`,
        profile: "interactive",
      });
      const rtName = resolveRuntimeDisplayName(runtimeConfigs, resp.runtime_id);
      const modelInfo = resolveModelDisplayInfo(runtimeConfigs, resp.runtime_id, resp.model);
      setMessagesByBot((prev) => ({
        ...prev,
        [selectedBotId]: [
          ...(prev[selectedBotId] ?? []),
          {
            id: `a-${Date.now()}`,
            role: "assistant",
            content: resp.reply,
            meta: `${rtName} · ${modelInfo.label}`,
          },
        ],
      }));
    } catch (e) {
      setMessagesByBot((prev) => ({
        ...prev,
        [selectedBotId]: [
          ...(prev[selectedBotId] ?? []),
          { id: `e-${Date.now()}`, role: "system", content: `调用失败：${String(e)}` },
        ],
      }));
    } finally {
      setSending(false);
    }
  };

  const handleSendRoom = async () => {
    if (!selectedRoomId || !roomDraft.trim() || sending) return;
    const text = roomDraft.trim();
    setRoomDraft("");
    setSending(true);
    try {
      await api.sendRoomMessage(selectedRoomId, text, {
        senderKind: "human",
        senderId: "owner",
        triggerBots: true,
      });
      await loadRoomDetail(selectedRoomId);
    } catch (e) {
      toast.err(`群消息发送失败：${String(e)}`);
    } finally {
      setSending(false);
    }
  };

  const handleDelegate = async () => {
    if (!selectedRoomId || !delegateFrom || !delegateTo || !delegateBrief.trim() || sending) return;
    setSending(true);
    try {
      await api.delegateRoomBot(selectedRoomId, delegateFrom, delegateTo, delegateBrief.trim(), 0);
      setDelegateBrief("");
      await loadRoomDetail(selectedRoomId);
      toast.ok(`已完成委托：${delegateFrom} → ${delegateTo}`);
    } catch (e) {
      toast.err(String(e));
      await loadRoomDetail(selectedRoomId);
    } finally {
      setSending(false);
    }
  };

  const handleInviteRoomBot = async () => {
    if (!selectedRoomId || !inviteBotId) return;
    try {
      const next = await api.inviteRoomMembers(selectedRoomId, [inviteBotId], []);
      setRoomDetail(next);
      setInviteBotId("");
      toast.ok("已邀请助手入群");
    } catch (e) {
      toast.err(`邀请失败：${String(e)}`);
    }
  };

  const handleArchiveRoom = async () => {
    if (!roomDetail) return;
    try {
      await api.archiveRoom(roomDetail.room.id, false);
      toast.ok(`已归档群聊「${roomDetail.room.name}」`);
      setSelectedRoomId(null);
      setRoomDetail(null);
      await loadList();
    } catch (e) {
      toast.err(`归档失败：${String(e)}`);
    }
  };

  const handleHeartbeat = async () => {
    if (!selectedBotId || sending) return;
    setSending(true);
    try {
      const res = await api.runBotHeartbeat(selectedBotId);
      setMessagesByBot((prev) => ({
        ...prev,
        [selectedBotId]: [
          ...(prev[selectedBotId] ?? []),
          {
            id: `hb-${Date.now()}`,
            role: "system",
            content: res.silent
              ? `周期自检完成：无待办阻塞（${res.silence_token}）`
              : `周期自检反馈：\n${res.output}`,
          },
        ],
      }));
    } catch (e) {
      toast.err(`自检失败：${String(e)}`);
    } finally {
      setSending(false);
    }
  };

  const handleToggleEnabled = async () => {
    if (!detail) return;
    try {
      const next = await api.setBotEnabled(detail.config.id, !detail.config.enabled);
      setDetail(next);
      await loadList();
    } catch (e) {
      toast.err(`切换状态失败：${String(e)}`);
    }
  };

  const handleClone = async () => {
    if (!detail) return;
    try {
      const cloned = await api.cloneBot(detail.config.id, `${detail.config.id}-copy`);
      toast.ok(`已克隆为「${cloned.config.name}」`);
      await loadList();
      setSelectionKind("bot");
      setSelectedBotId(cloned.config.id);
    } catch (e) {
      toast.err(`克隆失败：${String(e)}`);
    }
  };

  const handleDelete = async () => {
    if (!detail) return;
    try {
      await api.deleteBot(detail.config.id, false);
      toast.ok(`已归档助手「${detail.config.name}」`);
      setSelectedBotId(null);
      await loadList();
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
    }
  };

  const handleSaveMemory = async () => {
    if (!selectedBotId) return;
    setMemSaving(true);
    try {
      await api.writeBotMemoryFile(selectedBotId, selectedMemFile, memContent);
      toast.ok(`已保存 ${selectedMemFile}`);
    } catch (e) {
      toast.err(`保存记忆失败：${String(e)}`);
    } finally {
      setMemSaving(false);
    }
  };

  const handleAddAction = async () => {
    if (!newActionTitle.trim()) return;
    try {
      await api.addActionItem({
        title: newActionTitle.trim(),
        owner_kind: "human",
        owner_ref: "owner",
        creator_bot_id: selectionKind === "bot" ? selectedBotId : null,
        linked_room_id: selectionKind === "room" ? selectedRoomId : null,
      });
      setNewActionTitle("");
      if (selectionKind === "bot" && selectedBotId) await loadBotDetail(selectedBotId);
      if (selectionKind === "room" && selectedRoomId) await loadRoomDetail(selectedRoomId);
    } catch (e) {
      toast.err(`新增行动项失败：${String(e)}`);
    }
  };

  const handleBindWf = async () => {
    if (!detail || !bindWfId.trim()) return;
    try {
      const next = await api.bindBotWorkflow(detail.config.id, {
        id: "",
        workflow_id: bindWfId.trim(),
        mode: bindWfMode,
        description: "",
        events: bindWfMode === "supervisor" ? ["approval_requested", "review_requested"] : [],
        notify_target: bindNotifyTarget.trim() || null,
        auto_create_room: false,
        enabled: true,
      });
      setDetail(next);
      setBindNotifyTarget("");
      toast.ok("已绑定工作流");
    } catch (e) {
      toast.err(`绑定失败：${String(e)}`);
    }
  };

  const handleBindCh = async () => {
    if (!detail || !bindChAccount) return;
    try {
      const next = await api.bindBotChannel(detail.config.id, bindChAccount, "pairing", "allowlist", true);
      setDetail(next);
      toast.ok("已绑定外部通道账号");
    } catch (e) {
      toast.err(`绑定通道失败：${String(e)}`);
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
      toast.err(`Daemon 操作失败：${String(e)}`);
    } finally {
      setDaemonBusy(false);
    }
  };

  const handleRunOptimize = async () => {
    if (!detail || !optWfId.trim()) return;
    setOptBusy(true);
    try {
      const rep = await api.optimizeWorkflowWithBot({
        botId: detail.config.id,
        workflowId: optWfId.trim(),
        instruction: optInstruction.trim() || null,
      });
      setOptReport(rep);
      toast.ok(rep.validation_ok ? "已生成通过 DAG 校验的优化草案" : "已生成优化草案（含校验警告）");
    } catch (e) {
      toast.err(`优化体检失败：${String(e)}`);
    } finally {
      setOptBusy(false);
    }
  };

  // 保存完整 BotConfig（用于自主权矩阵、定时例程与事件触发器即时更新）
  const persistBotConfig = async (next: BotConfig, okMsg: string) => {
    setConfigSaving(true);
    try {
      const updated = await api.updateBotConfig(next);
      setDetail(updated);
      await loadList();
      toast.ok(okMsg);
    } catch (e) {
      toast.err(`保存助手配置失败：${String(e)}`);
    } finally {
      setConfigSaving(false);
    }
  };

  const handleAutonomyChange = (key: EditableAutonomyKey, decision: AutonomyDecision) => {
    if (!detail) return;
    const next: BotConfig = {
      ...detail.config,
      autonomy: {
        ...detail.config.autonomy,
        [key]: decision,
      },
    };
    void persistBotConfig(next, "已更新自主权策略");
  };

  const handleAddRoutine = () => {
    if (!detail) return;
    const cron = newRoutineCron.trim();
    const prompt = newRoutinePrompt.trim();
    if (!cron || !prompt) {
      toast.err("请填写 Cron 表达式与执行提示词");
      return;
    }
    const id = `routine-${Date.now().toString(36).slice(-5)}`;
    const deliver_to = newRoutineTarget.trim() ? [newRoutineTarget.trim()] : [];
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        routines: [
          ...detail.config.work_mode.routines,
          {
            id,
            cron,
            timezone: "Asia/Shanghai",
            prompt,
            deliver_to,
            profile: "background",
            enabled: true,
          },
        ],
      },
    };
    setNewRoutinePrompt("");
    setNewRoutineTarget("");
    void persistBotConfig(next, "已新增定时例程");
  };

  const handleToggleRoutine = (routineId: string) => {
    if (!detail) return;
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        routines: detail.config.work_mode.routines.map((r) =>
          r.id === routineId ? { ...r, enabled: !r.enabled } : r
        ),
      },
    };
    void persistBotConfig(next, "已更新例程状态");
  };

  const handleRemoveRoutine = (routineId: string) => {
    if (!detail) return;
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        routines: detail.config.work_mode.routines.filter((r) => r.id !== routineId),
      },
    };
    void persistBotConfig(next, "已删除定时例程");
  };

  const handleAddEventTrigger = () => {
    if (!detail) return;
    const events = newTriggerEvents
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);
    const prompt = newTriggerPrompt.trim();
    if (events.length === 0 || !prompt) {
      toast.err("请填写至少一个事件模式与触发提示词");
      return;
    }
    const cooldown = Math.max(0, Number.parseInt(newTriggerCooldown, 10) || 60);
    const id = `evt-${Date.now().toString(36).slice(-5)}`;
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        event_triggers: [
          ...detail.config.work_mode.event_triggers,
          {
            id,
            source: "zeroflow_event",
            events,
            action_prompt: prompt,
            cooldown_secs: cooldown,
            enabled: true,
          },
        ],
      },
    };
    setNewTriggerPrompt("");
    void persistBotConfig(next, "已新增事件触发器");
  };

  const handleToggleEventTrigger = (triggerId: string) => {
    if (!detail) return;
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        event_triggers: detail.config.work_mode.event_triggers.map((t) =>
          t.id === triggerId ? { ...t, enabled: !t.enabled } : t
        ),
      },
    };
    void persistBotConfig(next, "已更新触发器状态");
  };

  const handleRemoveEventTrigger = (triggerId: string) => {
    if (!detail) return;
    const next: BotConfig = {
      ...detail.config,
      work_mode: {
        ...detail.config.work_mode,
        event_triggers: detail.config.work_mode.event_triggers.filter((t) => t.id !== triggerId),
      },
    };
    void persistBotConfig(next, "已删除事件触发器");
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

  // 打开群共享黑板编辑态并填充当前值
  const handleStartEditBlackboard = () => {
    if (!roomDetail) return;
    setBbGoalDraft(roomDetail.room.blackboard.goal ?? "");
    setBbFlowsDraft(roomDetail.room.blackboard.linked_flow_ids.join(", "));
    setBbNotesDraft(roomDetail.room.blackboard.notes.join("\n"));
    setEditingBlackboard(true);
  };

  const handleSaveBlackboard = async () => {
    if (!roomDetail) return;
    setBbSaving(true);
    try {
      const nextBlackboard = {
        ...roomDetail.room.blackboard,
        goal: bbGoalDraft.trim(),
        linked_flow_ids: bbFlowsDraft
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
        notes: bbNotesDraft
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean),
      };
      const updated = await api.updateRoomBlackboard(roomDetail.room.id, nextBlackboard);
      setRoomDetail(updated);
      setEditingBlackboard(false);
      await loadList();
      toast.ok("已更新群共享黑板");
    } catch (e) {
      toast.err(`更新群共享黑板失败：${String(e)}`);
    } finally {
      setBbSaving(false);
    }
  };

  const handleAppendMention = (botId: string) => {
    const token = `@${botId} `;
    setRoomDraft((prev) => (prev.endsWith(" ") || prev.length === 0 ? `${prev}${token}` : `${prev} ${token}`));
  };

  const handleOpenServiceModal = async () => {
    setServiceModalOpen(true);
    setServiceBusy(true);
    try {
      const preview = await api.installDaemonService(true);
      setServiceInfo(preview);
    } catch (e) {
      toast.err(`读取系统服务配置失败：${String(e)}`);
    } finally {
      setServiceBusy(false);
    }
  };

  const handleInstallService = async () => {
    setServiceBusy(true);
    try {
      const res = await api.installDaemonService(false);
      setServiceInfo(res);
      toast.ok(res.message || "已安装开机自启服务");
    } catch (e) {
      toast.err(`安装开机自启服务失败：${String(e)}`);
    } finally {
      setServiceBusy(false);
    }
  };

  const handleUninstallService = async () => {
    setServiceBusy(true);
    try {
      const res = await api.uninstallDaemonService(false);
      setServiceInfo(res);
      toast.ok(res.message || "已卸载开机自启服务");
    } catch (e) {
      toast.err(`卸载开机自启服务失败：${String(e)}`);
    } finally {
      setServiceBusy(false);
    }
  };

  const selectedRtDisplay = detail?.config.execution.runtime_id
    ? resolveRuntimeDisplayName(runtimeConfigs, detail.config.execution.runtime_id)
    : "";
  const selectedModelInfo = detail?.config.execution.model
    ? resolveModelDisplayInfo(
        runtimeConfigs,
        detail.config.execution.runtime_id,
        detail.config.execution.model
      )
    : null;

  const roomBotOptions = useMemo(() => {
    if (!roomDetail) return [];
    return roomDetail.members
      .filter((m) => m.member_kind === "bot")
      .map((m) => {
        const b = bots.find((x) => x.id === m.member_id);
        return { value: m.member_id, label: b ? `${b.name} (${b.id})` : m.member_id };
      });
  }, [roomDetail, bots]);

  const invitableBotOptions = useMemo(() => {
    if (!roomDetail) return [];
    const joined = new Set(
      roomDetail.members.filter((m) => m.member_kind === "bot").map((m) => m.member_id)
    );
    return [
      { value: "", label: "选择要邀请的助手" },
      ...bots
        .filter((b) => !joined.has(b.id))
        .map((b) => ({ value: b.id, label: `${b.name} (${b.id})` })),
    ];
  }, [roomDetail, bots]);

  return (
    <div
      style={{
        display: "flex",
        flex: 1,
        minHeight: 0,
        width: "100%",
        background: "var(--zf-bg-canvas)",
      }}
    >
      <TitlebarPortal>
        <div
          className="zf-titlebar-page-bar"
          data-tauri-drag-region
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            width: "100%",
            padding: "0 12px",
            gap: 12,
          }}
        >
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }} data-tauri-drag-region>
            <Bot size={15} strokeWidth={1.5} />
            <span
              style={{
                fontSize: "var(--zf-text-sm)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              助手与群聊
            </span>
            <Badge variant={daemon?.running ? "ok" : "neutral"}>
              <Activity size={11} strokeWidth={1.5} />{" "}
              {daemon?.running ? `Daemon 在线 (${daemon.connected_clients})` : "本地直连模式"}
            </Badge>
            <Button
              variant="ghost"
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
              <ServerCog size={13} strokeWidth={1.5} /> 自启服务
            </Button>
          </div>
          <div style={{ display: "inline-flex", gap: 6, alignItems: "center" }}>
            <Button
              variant="ghost"
              size="icon"
              title={inspectorOpen ? "收起右侧详情栏" : "展开右侧详情栏"}
              aria-label={inspectorOpen ? "收起右侧详情栏" : "展开右侧详情栏"}
              onClick={() => setInspectorOpen((v) => !v)}
            >
              {inspectorOpen ? (
                <PanelRightClose size={14} strokeWidth={1.5} />
              ) : (
                <PanelRightOpen size={14} strokeWidth={1.5} />
              )}
            </Button>
            <Button variant="secondary" size="sm" onClick={() => setCreateRoomOpen(true)}>
              <Users size={13} strokeWidth={1.5} /> 拉群
            </Button>
            <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
              <Plus size={13} strokeWidth={1.5} /> 新建助手
            </Button>
          </div>
        </div>
      </TitlebarPortal>

      {/* 左栏：助手列表 + 协作群聊列表（窄屏自动收窄避免挤压中栏） */}
      <aside
        style={{
          width: viewportWidth < 900 ? 204 : 256,
          flexShrink: 0,
          borderRight: "1px solid var(--zf-border-subtle)",
          background: "var(--zf-bg-surface)",
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
        }}
      >
        <div style={{ padding: 8, borderBottom: "1px solid var(--zf-border-subtle)" }}>
          <Input
            value={tagFilter}
            onChange={(e) => setTagFilter(e.target.value)}
            placeholder="筛选助手、标签或群聊…"
          />
        </div>
        <div
          style={{
            flex: 1,
            overflowY: "auto",
            overscrollBehavior: "contain",
            padding: 8,
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          {/* 自定义助手段 */}
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <div
              style={{
                padding: "0 6px",
                fontSize: "var(--zf-text-2xs)",
                fontWeight: 600,
                color: "var(--zf-text-muted)",
              }}
            >
              助手（{filteredBots.length}）
            </div>
            {filteredBots.length === 0 ? (
              <div
                style={{
                  padding: "10px 6px",
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-muted)",
                }}
              >
                暂无助手
              </div>
            ) : (
              filteredBots.map((b) => {
                const active = selectionKind === "bot" && b.id === selectedBotId;
                const rtLabel = b.runtime_id
                  ? resolveRuntimeDisplayName(runtimeConfigs, b.runtime_id)
                  : "";
                return (
                  <button
                    key={b.id}
                    type="button"
                    onClick={() => {
                      setSelectionKind("bot");
                      setSelectedBotId(b.id);
                    }}
                    style={{
                      textAlign: "left",
                      padding: "8px 10px",
                      borderRadius: "var(--zf-radius-md)",
                      border: active
                        ? "1px solid var(--zf-accent-border)"
                        : "1px solid transparent",
                      background: active ? "var(--zf-bg-elevated)" : "transparent",
                      cursor: "pointer",
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 6,
                      }}
                    >
                      <span
                        style={{
                          fontSize: "var(--zf-text-sm)",
                          fontWeight: 500,
                          color: "var(--zf-text-primary)",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {b.name}
                      </span>
                      <Badge variant={b.enabled ? "ok" : "neutral"}>
                        {b.enabled ? "启用" : "停用"}
                      </Badge>
                    </div>
                    <div
                      style={{
                        fontSize: "var(--zf-text-2xs)",
                        color: "var(--zf-text-muted)",
                      }}
                    >
                      {rtLabel || "自动运行时"}
                      {b.tags.length > 0 ? ` · ${b.tags.join(" / ")}` : ""}
                    </div>
                  </button>
                );
              })
            )}
          </div>

          {/* 协作群聊段 */}
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <div
              style={{
                padding: "0 6px",
                fontSize: "var(--zf-text-2xs)",
                fontWeight: 600,
                color: "var(--zf-text-muted)",
              }}
            >
              协作群聊（{filteredRooms.length}）
            </div>
            {filteredRooms.length === 0 ? (
              <div
                style={{
                  padding: "10px 6px",
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-muted)",
                }}
              >
                暂无群聊，点击右上角拉群
              </div>
            ) : (
              filteredRooms.map((r) => {
                const active = selectionKind === "room" && r.id === selectedRoomId;
                return (
                  <button
                    key={r.id}
                    type="button"
                    onClick={() => {
                      setSelectionKind("room");
                      setSelectedRoomId(r.id);
                    }}
                    style={{
                      textAlign: "left",
                      padding: "8px 10px",
                      borderRadius: "var(--zf-radius-md)",
                      border: active
                        ? "1px solid var(--zf-accent-border)"
                        : "1px solid transparent",
                      background: active ? "var(--zf-bg-elevated)" : "transparent",
                      cursor: "pointer",
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 6,
                      }}
                    >
                      <span
                        style={{
                          fontSize: "var(--zf-text-sm)",
                          fontWeight: 500,
                          color: "var(--zf-text-primary)",
                          overflow: "hidden",
                          textOverflow: "ellipsis",
                          whiteSpace: "nowrap",
                        }}
                      >
                        {r.name}
                      </span>
                      {r.external_chat_id ? (
                        <Badge variant="info">飞书</Badge>
                      ) : (
                        <Badge variant="neutral">站内</Badge>
                      )}
                    </div>
                    <div
                      style={{
                        fontSize: "var(--zf-text-2xs)",
                        color: "var(--zf-text-muted)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {r.blackboard.goal || `上限 ${r.max_bot_hops} 跳`}
                    </div>
                  </button>
                );
              })
            )}
          </div>
        </div>
      </aside>

      {/* 中栏：Bot 私聊舞台 或 多 Bot 协作群聊舞台 */}
      <main
        style={{
          flex: 1,
          minWidth: 260,
          display: "flex",
          flexDirection: "column",
          borderRight: inspectorOpen ? "1px solid var(--zf-border-subtle)" : "none",
        }}
      >
        {selectionKind === "room" ? (
          !roomDetail ? (
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
              <EmptyState
                icon={<Users size={22} strokeWidth={1.5} />}
                title="选择或新建协作群聊"
                description="把多个自定义助手拉到同一个群聊，可选同时拉起真实飞书群并邀请同事。"
                action={
                  <Button variant="primary" size="sm" onClick={() => setCreateRoomOpen(true)}>
                    <Users size={13} strokeWidth={1.5} /> 新建协作群聊
                  </Button>
                }
              />
            </div>
          ) : (
            <>
              <header
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  padding: "10px 16px",
                  borderBottom: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-surface)",
                  gap: 12,
                }}
              >
                <div style={{ minWidth: 0 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <MessageSquare size={15} strokeWidth={1.5} />
                    <span
                      style={{
                        fontSize: "var(--zf-text-base)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      {roomDetail.room.name}
                    </span>
                    {roomDetail.room.external_chat_id && (
                      <Badge variant="info">{roomDetail.room.external_chat_id}</Badge>
                    )}
                    <Badge variant="neutral">最多 {roomDetail.room.max_bot_hops} 跳</Badge>
                  </div>
                  {roomDetail.room.blackboard.goal && (
                    <div
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-secondary)",
                        marginTop: 2,
                      }}
                    >
                      目标：{roomDetail.room.blackboard.goal}
                    </div>
                  )}
                </div>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => void handleArchiveRoom()}
                >
                  <Archive size={13} strokeWidth={1.5} /> 归档群聊
                </Button>
              </header>

              <div
                style={{
                  flex: 1,
                  overflowY: "auto",
                  overscrollBehavior: "contain",
                  padding: 16,
                  display: "flex",
                  flexDirection: "column",
                  gap: 10,
                }}
              >
                {roomDetail.recent_messages.length === 0 ? (
                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                      textAlign: "center",
                      marginTop: 40,
                    }}
                  >
                    在群内发消息即可触发主助手，或使用 @助手ID 精准点名指定助手。
                  </div>
                ) : (
                  roomDetail.recent_messages.map((m) => (
                    <div
                      key={m.id}
                      style={{
                        alignSelf: m.sender_kind === "human" ? "flex-end" : "flex-start",
                        maxWidth: "82%",
                        padding: "10px 14px",
                        borderRadius: "var(--zf-radius-lg)",
                        border: "1px solid var(--zf-border-subtle)",
                        background:
                          m.sender_kind === "human"
                            ? "var(--zf-accent)"
                            : m.sender_kind === "system"
                            ? "var(--zf-bg-surface)"
                            : "var(--zf-bg-elevated)",
                        color:
                          m.sender_kind === "human"
                            ? "var(--zf-accent-fg)"
                            : "var(--zf-text-primary)",
                        fontSize: "var(--zf-text-sm)",
                        whiteSpace: "pre-wrap",
                        lineHeight: 1.55,
                      }}
                    >
                      <div
                        style={{
                          marginBottom: 4,
                          fontSize: "var(--zf-text-2xs)",
                          fontWeight: 500,
                          opacity: 0.8,
                        }}
                      >
                        {m.sender_kind === "bot"
                          ? `助手 · ${m.sender_id}`
                          : m.sender_kind === "system"
                          ? `系统 · ${m.sender_id}`
                          : m.sender_id}
                        {m.hop_depth > 0 ? ` · hop ${m.hop_depth}` : ""}
                      </div>
                      {m.content}
                    </div>
                  ))
                )}
              </div>

              <div
                style={{
                  padding: 12,
                  borderTop: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-surface)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                {/* 快捷 @助手 点名 Chip */}
                {roomBotOptions.length > 0 && (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "center" }}>
                    <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                      快捷点名：
                    </span>
                    {roomBotOptions.map((opt) => (
                      <Button
                        key={opt.value}
                        variant="ghost"
                        size="sm"
                        title={`插入 @${opt.value}`}
                        onClick={() => handleAppendMention(opt.value)}
                        style={{
                          padding: "2px 8px",
                          height: 22,
                          fontSize: "var(--zf-text-2xs)",
                          fontFamily: "var(--zf-font-mono)",
                          border: "1px solid var(--zf-border-subtle)",
                          borderRadius: "var(--zf-radius-sm)",
                        }}
                      >
                        @{opt.value}
                      </Button>
                    ))}
                  </div>
                )}
                <div style={{ display: "flex", gap: 8, alignItems: "flex-end" }}>
                  <Textarea
                    rows={2}
                    value={roomDraft}
                    onChange={(e) => setRoomDraft(e.target.value)}
                    placeholder="发送群消息（可用 @助手ID 点名）…"
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !e.shiftKey) {
                        e.preventDefault();
                        void handleSendRoom();
                      }
                    }}
                  />
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={sending || !roomDraft.trim()}
                    onClick={() => void handleSendRoom()}
                  >
                    <Send size={13} strokeWidth={1.5} /> {sending ? "发送中…" : "发送"}
                  </Button>
                </div>
              </div>
            </>
          )
        ) : !detail ? (
          <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
            <EmptyState
              icon={<Bot size={22} strokeWidth={1.5} />}
              title="选择或创建一个助手"
              description="ZeroFlow 提供记忆、工作模式、工作流与飞书通道等能力原语，不预定义固定角色。"
              action={
                <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
                  <Plus size={13} strokeWidth={1.5} /> 创建第一个助手
                </Button>
              }
            />
          </div>
        ) : (
          <>
            <header
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                padding: "10px 16px",
                borderBottom: "1px solid var(--zf-border-subtle)",
                background: "var(--zf-bg-surface)",
                gap: 12,
              }}
            >
              <div style={{ minWidth: 0 }}>
                <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                  <span
                    style={{
                      fontSize: "var(--zf-text-base)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    {detail.config.name}
                  </span>
                  <span
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                      fontFamily: "var(--zf-font-mono)",
                    }}
                  >
                    {detail.config.id}
                  </span>
                </div>
                <div
                  style={{
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-secondary)",
                    marginTop: 2,
                  }}
                >
                  {selectedRtDisplay || "自动运行时"}
                  {selectedModelInfo && (
                    <span
                      title={selectedModelInfo.tooltip}
                      style={{
                        fontFamily: selectedModelInfo.isFriendly
                          ? "var(--zf-font-sans)"
                          : "var(--zf-font-mono)",
                      }}
                    >
                      {` · ${selectedModelInfo.label}`}
                    </span>
                  )}
                  {detail.config.description ? ` · ${detail.config.description}` : ""}
                </div>
              </div>
              <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={sending}
                  onClick={() => void handleHeartbeat()}
                >
                  <HeartPulse size={13} strokeWidth={1.5} /> 自检
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  title={detail.config.enabled ? "停用助手" : "启用助手"}
                  aria-label={detail.config.enabled ? "停用助手" : "启用助手"}
                  onClick={() => void handleToggleEnabled()}
                >
                  <Power size={14} strokeWidth={1.5} />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  title="克隆助手"
                  aria-label="克隆助手"
                  onClick={() => void handleClone()}
                >
                  <Copy size={14} strokeWidth={1.5} />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  title="归档删除助手"
                  aria-label="归档删除助手"
                  onClick={() => void handleDelete()}
                >
                  <Trash2 size={14} strokeWidth={1.5} />
                </Button>
              </div>
            </header>

            <div
              style={{
                flex: 1,
                overflowY: "auto",
                overscrollBehavior: "contain",
                padding: 16,
                display: "flex",
                flexDirection: "column",
                gap: 12,
              }}
            >
              {currentMessages.length === 0 ? (
                <div
                  style={{
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-muted)",
                    textAlign: "center",
                    marginTop: 40,
                  }}
                >
                  开始与「{detail.config.name}」对话；所有消息将加载其长期记忆与绑定策略。
                </div>
              ) : (
                currentMessages.map((m) => (
                  <div
                    key={m.id}
                    style={{
                      alignSelf: m.role === "user" ? "flex-end" : "flex-start",
                      maxWidth: "82%",
                      padding: "10px 14px",
                      borderRadius: "var(--zf-radius-lg)",
                      border: "1px solid var(--zf-border-subtle)",
                      background:
                        m.role === "user"
                          ? "var(--zf-accent)"
                          : m.role === "system"
                          ? "var(--zf-bg-surface)"
                          : "var(--zf-bg-elevated)",
                      color:
                        m.role === "user"
                          ? "var(--zf-accent-fg)"
                          : "var(--zf-text-primary)",
                      fontSize: "var(--zf-text-sm)",
                      whiteSpace: "pre-wrap",
                      lineHeight: 1.55,
                    }}
                  >
                    {m.content}
                    {m.meta && (
                      <div
                        style={{
                          marginTop: 6,
                          fontSize: "var(--zf-text-2xs)",
                          color: "var(--zf-text-muted)",
                        }}
                      >
                        {m.meta}
                      </div>
                    )}
                  </div>
                ))
              )}
            </div>

            <div
              style={{
                padding: 12,
                borderTop: "1px solid var(--zf-border-subtle)",
                background: "var(--zf-bg-surface)",
                display: "flex",
                gap: 8,
                alignItems: "flex-end",
              }}
            >
              <Textarea
                rows={2}
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
                placeholder={`给「${detail.config.name}」发消息…`}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSendBot();
                  }
                }}
              />
              <Button
                variant="primary"
                size="sm"
                disabled={sending || !draft.trim()}
                onClick={() => void handleSendBot()}
              >
                <Send size={13} strokeWidth={1.5} /> {sending ? "发送中…" : "发送"}
              </Button>
            </div>
          </>
        )}
      </main>

      {/* 右栏：Bot 配置面板 或 群聊黑板/成员/委托面板（支持窄屏折叠与手动开关） */}
      {inspectorOpen && (
      <aside
        style={{
          width: viewportWidth < 1200 ? 296 : 340,
          flexShrink: 0,
          background: "var(--zf-bg-surface)",
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
        }}
      >
        {selectionKind === "room" ? (
          <div
            style={{
              flex: 1,
              overflowY: "auto",
              overscrollBehavior: "contain",
              padding: 12,
              display: "flex",
              flexDirection: "column",
              gap: 14,
            }}
          >
            {!roomDetail ? (
              <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                选择协作群聊后可查看共享黑板、成员与发起 Bot 委托。
              </div>
            ) : (
              <>
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 6,
                    }}
                  >
                    <span
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      群共享黑板
                    </span>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() =>
                        editingBlackboard
                          ? setEditingBlackboard(false)
                          : handleStartEditBlackboard()
                      }
                    >
                      <Pencil size={12} strokeWidth={1.5} />{" "}
                      {editingBlackboard ? "取消" : "编辑"}
                    </Button>
                  </div>
                  {editingBlackboard ? (
                    <div
                      style={{
                        padding: 10,
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-default)",
                        background: "var(--zf-bg-canvas)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <Field label="群目标">
                        <Input
                          value={bbGoalDraft}
                          onChange={(e) => setBbGoalDraft(e.target.value)}
                          placeholder="一句话描述本群要达成的目标"
                        />
                      </Field>
                      <Field label="关联工作流 ID（逗号分隔）">
                        <Input
                          value={bbFlowsDraft}
                          onChange={(e) => setBbFlowsDraft(e.target.value)}
                          placeholder="flow-1, demo-workflow"
                        />
                      </Field>
                      <Field label="协作共识 / 笔记（每行一条）">
                        <Textarea
                          rows={4}
                          value={bbNotesDraft}
                          onChange={(e) => setBbNotesDraft(e.target.value)}
                          placeholder="记录群内达成的关键结论或约束…"
                        />
                      </Field>
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={bbSaving}
                        onClick={() => void handleSaveBlackboard()}
                      >
                        <Check size={13} strokeWidth={1.5} />{" "}
                        {bbSaving ? "保存中…" : "保存黑板"}
                      </Button>
                    </div>
                  ) : (
                    <div
                      style={{
                        padding: "10px 12px",
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-subtle)",
                        background: "var(--zf-bg-canvas)",
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-secondary)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                      }}
                    >
                      <div>目标：{roomDetail.room.blackboard.goal || "（未设置）"}</div>
                      <div>
                        关联工作流：
                        {roomDetail.room.blackboard.linked_flow_ids.length > 0
                          ? roomDetail.room.blackboard.linked_flow_ids.join(", ")
                          : "（未绑定）"}
                      </div>
                      <div>主路由助手：{roomDetail.room.primary_bot_id || "（无）"}</div>
                      {roomDetail.room.external_account_id && (
                        <div>
                          外部账号：{roomDetail.room.external_account_id}
                        </div>
                      )}
                      {roomDetail.room.blackboard.notes.length > 0 && (
                        <div
                          style={{
                            marginTop: 4,
                            paddingTop: 6,
                            borderTop: "1px solid var(--zf-border-subtle)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 2,
                          }}
                        >
                          <span style={{ color: "var(--zf-text-muted)" }}>共识笔记：</span>
                          {roomDetail.room.blackboard.notes.map((n, idx) => (
                            <div key={`${idx}-${n}`}>· {n}</div>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
                </div>

                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    群成员（{roomDetail.members.length}）
                  </div>
                  {roomDetail.members.map((m) => (
                    <div
                      key={`${m.member_kind}:${m.member_id}`}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        padding: "6px 10px",
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <span>{m.member_id}</span>
                      <Badge variant={m.member_kind === "bot" ? "accent" : "neutral"}>
                        {m.member_kind === "bot"
                          ? m.bound_account_id
                            ? `助手 · ${m.bound_account_id}`
                            : "助手"
                          : "成员"}
                      </Badge>
                    </div>
                  ))}
                  {invitableBotOptions.length > 1 && (
                    <div style={{ display: "flex", gap: 6 }}>
                      <Select
                        value={inviteBotId}
                        onValueChange={setInviteBotId}
                        options={invitableBotOptions}
                      />
                      <Button variant="secondary" size="sm" onClick={() => void handleInviteRoomBot()}>
                        <UserPlus size={13} strokeWidth={1.5} /> 邀请
                      </Button>
                    </div>
                  )}
                </div>

                {roomBotOptions.length >= 2 && (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    <div
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      助手间显式委托（防循环上限 {roomDetail.room.max_bot_hops} 跳）
                    </div>
                    <Select
                      value={delegateFrom}
                      onValueChange={setDelegateFrom}
                      options={roomBotOptions}
                    />
                    <Select
                      value={delegateTo}
                      onValueChange={setDelegateTo}
                      options={roomBotOptions}
                    />
                    <Textarea
                      rows={2}
                      value={delegateBrief}
                      onChange={(e) => setDelegateBrief(e.target.value)}
                      placeholder="委托任务简报…"
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={sending || !delegateBrief.trim()}
                      onClick={() => void handleDelegate()}
                    >
                      <ArrowRightLeft size={13} strokeWidth={1.5} /> 发起委托
                    </Button>
                  </div>
                )}

                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    群行动项（{roomDetail.active_actions.length}）
                  </div>
                  <div style={{ display: "flex", gap: 6 }}>
                    <Input
                      value={newActionTitle}
                      onChange={(e) => setNewActionTitle(e.target.value)}
                      placeholder="新增群行动项…"
                    />
                    <Button variant="primary" size="sm" onClick={() => void handleAddAction()}>
                      <Plus size={13} strokeWidth={1.5} />
                    </Button>
                  </div>
                  {roomDetail.active_actions.map((a) => (
                    <div
                      key={a.id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        padding: "6px 10px",
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <span>{a.title}</span>
                      <Button
                        variant="ghost"
                        size="icon"
                        title="完成行动项"
                        aria-label="完成行动项"
                        onClick={() => {
                          void api.doneActionItem(a.id).then(() => {
                            if (selectedRoomId) void loadRoomDetail(selectedRoomId);
                          });
                        }}
                      >
                        <Check size={12} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                </div>
              </>
            )}
          </div>
        ) : (
          <>
            <div style={{ padding: 8, borderBottom: "1px solid var(--zf-border-subtle)" }}>
              <Tabs<InspectorTab>
                variant="pill"
                value={inspectorTab}
                onChange={setInspectorTab}
                ariaLabel="助手面板标签"
                items={[
                  { value: "mode", label: "模式" },
                  { value: "actions", label: "行动项" },
                  { value: "bindings", label: "绑定" },
                  { value: "memory", label: "记忆" },
                  { value: "audit", label: "审计" },
                ]}
              />
            </div>

            <div
              style={{
                flex: 1,
                overflowY: "auto",
                overscrollBehavior: "contain",
                padding: 12,
                display: "flex",
                flexDirection: "column",
                gap: 12,
              }}
            >
              {!detail ? (
                <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                  选择助手后可在此配置其工作模式、行动项、绑定关系与长期记忆。
                </div>
              ) : inspectorTab === "mode" ? (
                <>
                  <Field label="默认运行时">
                    <Select
                      value={detail.config.execution.runtime_id ?? ""}
                      onValueChange={(v) => {
                        void api
                          .patchBot(detail.config.id, "execution.runtime_id", v)
                          .then(setDetail)
                          .then(loadList);
                      }}
                      options={runtimeOptions}
                    />
                  </Field>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "8px 10px",
                      borderRadius: "var(--zf-radius-md)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)" }}>
                      被动响应（私聊 / 群聊触发）
                    </span>
                    <Button
                      variant={detail.config.work_mode.reactive ? "primary" : "secondary"}
                      size="sm"
                      onClick={() => {
                        void api
                          .setBotMode(detail.config.id, {
                            reactive: !detail.config.work_mode.reactive,
                          })
                          .then(setDetail);
                      }}
                    >
                      {detail.config.work_mode.reactive ? "已开启" : "已关闭"}
                    </Button>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      padding: "8px 10px",
                      borderRadius: "var(--zf-radius-md)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)" }}>
                      Heartbeat 周期自检
                    </span>
                    <Button
                      variant={detail.config.work_mode.heartbeat.enabled ? "primary" : "secondary"}
                      size="sm"
                      onClick={() => {
                        void api
                          .setBotMode(detail.config.id, {
                            heartbeat_enabled: !detail.config.work_mode.heartbeat.enabled,
                            heartbeat_interval_secs:
                              detail.config.work_mode.heartbeat.interval_secs || 900,
                          })
                          .then(setDetail);
                      }}
                    >
                      {detail.config.work_mode.heartbeat.enabled ? "已开启" : "已关闭"}
                    </Button>
                  </div>

                  {/* 编辑完整 bot.toml 原文 */}
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => void handleOpenTomlModal()}
                  >
                    <FileCode2 size={13} strokeWidth={1.5} /> 编辑 bot.toml
                  </Button>

                  {/* 自主权策略矩阵（对齐 Rust BotAutonomyConfig 原子动作） */}
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 10,
                      borderRadius: "var(--zf-radius-md)",
                      border: "1px solid var(--zf-border-subtle)",
                      background: "var(--zf-bg-canvas)",
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 6,
                        fontSize: "var(--zf-text-xs)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      <ShieldCheck size={13} strokeWidth={1.5} /> 自主权策略矩阵
                    </div>
                    {AUTONOMY_ACTION_ROWS.map((row) => (
                      <div
                        key={row.key}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                        }}
                      >
                        <span
                          style={{
                            fontSize: "var(--zf-text-xs)",
                            color: "var(--zf-text-secondary)",
                            minWidth: 0,
                          }}
                          title={row.key}
                        >
                          {row.label}
                        </span>
                        <div style={{ width: 112, flexShrink: 0 }}>
                          <Select
                            value={detail.config.autonomy[row.key] ?? "confirm"}
                            disabled={configSaving}
                            onValueChange={(v) =>
                              handleAutonomyChange(row.key, v as AutonomyDecision)
                            }
                            options={AUTONOMY_DECISION_OPTIONS}
                          />
                        </div>
                      </div>
                    ))}
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        paddingTop: 6,
                        borderTop: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <span
                        style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}
                        title="delete_resources"
                      >
                        删除资源等破坏性操作
                      </span>
                      <Badge variant="err">L3 硬底线：禁止自动执行</Badge>
                    </div>
                  </div>

                  {/* 定时例程（Cron Routines） */}
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 10,
                      borderRadius: "var(--zf-radius-md)",
                      border: "1px solid var(--zf-border-subtle)",
                      background: "var(--zf-bg-canvas)",
                    }}
                  >
                    <div
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      定时例程（{detail.config.work_mode.routines.length}）
                    </div>
                    {detail.config.work_mode.routines.map((r) => (
                      <div
                        key={r.id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          padding: "6px 8px",
                          borderRadius: "var(--zf-radius-sm)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-surface)",
                        }}
                      >
                        <div style={{ minWidth: 0, flex: 1 }}>
                          <div
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              color: "var(--zf-text-primary)",
                              fontFamily: "var(--zf-font-mono)",
                            }}
                          >
                            {r.cron}
                          </div>
                          <div
                            style={{
                              fontSize: "var(--zf-text-2xs)",
                              color: "var(--zf-text-muted)",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                            title={`${r.id} · ${r.timezone} · ${r.prompt}`}
                          >
                            {r.id} · {r.timezone}
                          </div>
                        </div>
                        <Button
                          variant={r.enabled ? "primary" : "secondary"}
                          size="sm"
                          disabled={configSaving}
                          onClick={() => handleToggleRoutine(r.id)}
                        >
                          {r.enabled ? "启用" : "停用"}
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title={`删除例程 ${r.id}`}
                          aria-label={`删除例程 ${r.id}`}
                          disabled={configSaving}
                          onClick={() => handleRemoveRoutine(r.id)}
                        >
                          <Trash2 size={13} strokeWidth={1.5} />
                        </Button>
                      </div>
                    ))}
                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <Input
                        value={newRoutineCron}
                        onChange={(e) => setNewRoutineCron(e.target.value)}
                        placeholder="Cron 表达式（如 0 18 * * 5）"
                      />
                      <Input
                        value={newRoutinePrompt}
                        onChange={(e) => setNewRoutinePrompt(e.target.value)}
                        placeholder="执行提示词"
                      />
                      <Input
                        value={newRoutineTarget}
                        onChange={(e) => setNewRoutineTarget(e.target.value)}
                        placeholder="投递目标（可选，如 room:<id>）"
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={configSaving}
                        onClick={handleAddRoutine}
                      >
                        <Plus size={13} strokeWidth={1.5} /> 新增例程
                      </Button>
                    </div>
                  </div>

                  {/* 事件触发器（Event Triggers） */}
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 10,
                      borderRadius: "var(--zf-radius-md)",
                      border: "1px solid var(--zf-border-subtle)",
                      background: "var(--zf-bg-canvas)",
                    }}
                  >
                    <div
                      style={{
                        fontSize: "var(--zf-text-xs)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      事件触发器（{detail.config.work_mode.event_triggers.length}）
                    </div>
                    {detail.config.work_mode.event_triggers.map((t) => (
                      <div
                        key={t.id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 6,
                          padding: "6px 8px",
                          borderRadius: "var(--zf-radius-sm)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-surface)",
                        }}
                      >
                        <div style={{ minWidth: 0, flex: 1 }}>
                          <div
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              color: "var(--zf-text-primary)",
                              fontFamily: "var(--zf-font-mono)",
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                            title={t.events.join(", ")}
                          >
                            {t.events.join(", ")}
                          </div>
                          <div
                            className="zf-tabular"
                            style={{
                              fontSize: "var(--zf-text-2xs)",
                              color: "var(--zf-text-muted)",
                            }}
                            title={t.action_prompt}
                          >
                            {t.id} · 冷却 {t.cooldown_secs}s
                          </div>
                        </div>
                        <Button
                          variant={t.enabled ? "primary" : "secondary"}
                          size="sm"
                          disabled={configSaving}
                          onClick={() => handleToggleEventTrigger(t.id)}
                        >
                          {t.enabled ? "启用" : "停用"}
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title={`删除触发器 ${t.id}`}
                          aria-label={`删除触发器 ${t.id}`}
                          disabled={configSaving}
                          onClick={() => handleRemoveEventTrigger(t.id)}
                        >
                          <Trash2 size={13} strokeWidth={1.5} />
                        </Button>
                      </div>
                    ))}
                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <Input
                        value={newTriggerEvents}
                        onChange={(e) => setNewTriggerEvents(e.target.value)}
                        placeholder="事件模式（逗号分隔，如 approval-updated, flow-updated）"
                      />
                      <Input
                        value={newTriggerCooldown}
                        onChange={(e) => setNewTriggerCooldown(e.target.value)}
                        placeholder="冷却秒数（默认 60）"
                      />
                      <Input
                        value={newTriggerPrompt}
                        onChange={(e) => setNewTriggerPrompt(e.target.value)}
                        placeholder="触发后执行的提示词"
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={configSaving}
                        onClick={handleAddEventTrigger}
                      >
                        <Plus size={13} strokeWidth={1.5} /> 新增触发器
                      </Button>
                    </div>
                  </div>
                </>
              ) : inspectorTab === "actions" ? (
                <>
                  <div style={{ display: "flex", gap: 6 }}>
                    <Input
                      value={newActionTitle}
                      onChange={(e) => setNewActionTitle(e.target.value)}
                      placeholder="快速记一条行动项…"
                    />
                    <Button variant="primary" size="sm" onClick={() => void handleAddAction()}>
                      <Plus size={13} strokeWidth={1.5} />
                    </Button>
                  </div>
                  {actions.length === 0 ? (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      暂无行动项
                    </div>
                  ) : (
                    actions.map((a) => (
                      <div
                        key={a.id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          padding: "8px 10px",
                          borderRadius: "var(--zf-radius-md)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-canvas)",
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              color: "var(--zf-text-primary)",
                              textDecoration: a.status === "done" ? "line-through" : "none",
                            }}
                          >
                            {a.title}
                          </div>
                          <div
                            style={{
                              fontSize: "var(--zf-text-2xs)",
                              color: "var(--zf-text-muted)",
                            }}
                          >
                            {a.priority} · {a.status}
                          </div>
                        </div>
                        {a.status !== "done" && (
                          <Button
                            variant="ghost"
                            size="icon"
                            title="标记完成"
                            aria-label="标记完成"
                            onClick={() => {
                              void api.doneActionItem(a.id).then(() => {
                                if (selectedBotId) void loadBotDetail(selectedBotId);
                              });
                            }}
                          >
                            <Check size={13} strokeWidth={1.5} />
                          </Button>
                        )}
                      </div>
                    ))
                  )}
                </>
              ) : inspectorTab === "bindings" ? (
                <>
                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    工作流绑定（{detail.config.workflow_bindings.length}）
                  </div>
                  {detail.config.workflow_bindings.map((wb) => (
                    <div
                      key={wb.id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        padding: "8px 10px",
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <div style={{ minWidth: 0, fontSize: "var(--zf-text-xs)" }}>
                        <div style={{ color: "var(--zf-text-primary)", fontWeight: 500 }}>
                          {wb.workflow_id} · {wb.mode}
                        </div>
                        {wb.notify_target && (
                          <div
                            style={{
                              color: "var(--zf-text-muted)",
                              fontSize: "var(--zf-text-2xs)",
                            }}
                          >
                            {wb.notify_target}
                          </div>
                        )}
                      </div>
                      <Button
                        variant="ghost"
                        size="icon"
                        title="解绑工作流"
                        aria-label="解绑工作流"
                        onClick={() => {
                          void api.unbindBotWorkflow(detail.config.id, wb.id).then(setDetail);
                        }}
                      >
                        <Trash2 size={12} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    <Input
                      value={bindWfId}
                      onChange={(e) => setBindWfId(e.target.value)}
                      placeholder="工作流 ID 或 *"
                    />
                    <Select
                      value={bindWfMode}
                      onValueChange={(v) => setBindWfMode(v as BotWorkflowBindingMode)}
                      options={[
                        { value: "trigger", label: "trigger（触发执行）" },
                        { value: "supervisor", label: "supervisor（监护与推送审批）" },
                        { value: "optimizer", label: "optimizer（定期优化）" },
                      ]}
                    />
                    <Input
                      value={bindNotifyTarget}
                      onChange={(e) => setBindNotifyTarget(e.target.value)}
                      placeholder="通知目标（如 channel:feishu-main:oc_xxx）"
                    />
                    <Button variant="secondary" size="sm" onClick={() => void handleBindWf()}>
                      <Link2 size={13} strokeWidth={1.5} /> 添加工作流绑定
                    </Button>
                  </div>

                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                      marginTop: 8,
                    }}
                  >
                    飞书 / IM 账号绑定（{detail.config.channel_bindings.length}）
                  </div>
                  {detail.config.channel_bindings.map((cb) => (
                    <div
                      key={cb.account_id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        padding: "8px 10px",
                        borderRadius: "var(--zf-radius-md)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <span>
                        {cb.account_id}（{cb.dm_policy}）
                      </span>
                      <Button
                        variant="ghost"
                        size="icon"
                        title="解绑通道账号"
                        aria-label="解绑通道账号"
                        onClick={() => {
                          void api
                            .unbindBotChannel(detail.config.id, cb.account_id)
                            .then(setDetail);
                        }}
                      >
                        <Trash2 size={12} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                  <div style={{ display: "flex", gap: 6 }}>
                    <Select
                      value={bindChAccount}
                      onValueChange={setBindChAccount}
                      options={[
                        { value: "", label: "选择已配置的飞书账号" },
                        ...channelAccounts.map((a) => ({
                          value: a.id,
                          label: `${a.display_name} (${a.id})`,
                        })),
                      ]}
                    />
                    <Button variant="secondary" size="sm" onClick={() => void handleBindCh()}>
                      绑定
                    </Button>
                  </div>

                  <div
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                      marginTop: 10,
                    }}
                  >
                    工作流优化体检
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    <Input
                      value={optWfId}
                      onChange={(e) => setOptWfId(e.target.value)}
                      placeholder="目标工作流 ID"
                    />
                    <Input
                      value={optInstruction}
                      onChange={(e) => setOptInstruction(e.target.value)}
                      placeholder="优化诉求（可选，如开启自愈策略）"
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={optBusy || !optWfId.trim()}
                      onClick={() => void handleRunOptimize()}
                    >
                      <Sparkles size={13} strokeWidth={1.5} />{" "}
                      {optBusy ? "体检中…" : "运行优化体检"}
                    </Button>
                    {optReport && (
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: "var(--zf-radius-md)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-canvas)",
                          fontSize: "var(--zf-text-xs)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <Badge variant={optReport.validation_ok ? "ok" : "err"}>
                            {optReport.validation_ok ? "DAG 校验通过" : "校验未通过"}
                          </Badge>
                          <span className="zf-tabular" style={{ color: "var(--zf-text-muted)" }}>
                            通过率 {(optReport.audit_first_pass_rate * 100).toFixed(0)}% · RSI {optReport.open_rsi_proposals}
                          </span>
                        </div>
                        <div style={{ color: "var(--zf-text-secondary)" }}>{optReport.summary}</div>
                        <details>
                          <summary style={{ cursor: "pointer", color: "var(--zf-text-muted)" }}>
                            展开 YAML 草案
                          </summary>
                          <pre
                            style={{
                              margin: "6px 0 0",
                              maxHeight: 180,
                              overflow: "auto",
                              fontSize: "var(--zf-text-2xs)",
                              fontFamily: "var(--zf-font-mono)",
                              whiteSpace: "pre-wrap",
                            }}
                          >
                            {optReport.proposed_yaml}
                          </pre>
                        </details>
                      </div>
                    )}
                  </div>
                </>
              ) : inspectorTab === "audit" ? (
                <>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 600,
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    <ShieldCheck size={13} strokeWidth={1.5} /> 策略护栏审计日志（{auditLogs.length}）
                  </div>
                  {auditLogs.length === 0 ? (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      暂无审计记录
                    </div>
                  ) : (
                    auditLogs.map((log) => (
                      <div
                        key={log.id}
                        style={{
                          padding: "8px 10px",
                          borderRadius: "var(--zf-radius-md)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-canvas)",
                          fontSize: "var(--zf-text-xs)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 2,
                        }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", gap: 6 }}>
                          <span style={{ fontFamily: "var(--zf-font-mono)", fontWeight: 500 }}>
                            {log.action}
                          </span>
                          <Badge
                            variant={
                              log.decision === "allow"
                                ? "ok"
                                : log.decision === "deny"
                                ? "err"
                                : "warn"
                            }
                          >
                            {log.risk_level.toUpperCase()} · {log.decision}
                          </Badge>
                        </div>
                        {log.payload_summary && (
                          <div style={{ color: "var(--zf-text-muted)", fontSize: "var(--zf-text-2xs)" }}>
                            {log.payload_summary}
                          </div>
                        )}
                      </div>
                    ))
                  )}
                </>
              ) : (
                <>
                  <Select
                    value={selectedMemFile}
                    onValueChange={setSelectedMemFile}
                    options={detail.memory_files.map((f) => ({ value: f, label: f }))}
                  />
                  <Textarea
                    rows={16}
                    value={memContent}
                    onChange={(e) => setMemContent(e.target.value)}
                    style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)" }}
                  />
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={memSaving}
                    onClick={() => void handleSaveMemory()}
                  >
                    {memSaving ? "保存中…" : `保存 ${selectedMemFile}`}
                  </Button>
                </>
              )}
            </div>
          </>
        )}
      </aside>
      )}

      {/* 新建助手弹窗 */}
      <Modal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="新建自定义助手"
        subtitle="助手能力完全由你自由组合，没有预设写死的角色分类。"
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
          <Field label="助手 ID" hint="小写字母、数字、- 或 _">
            <Input
              value={newId}
              onChange={(e) => setNewId(e.target.value)}
              placeholder="release-buddy"
            />
          </Field>
          <Field label="显示名称">
            <Input
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
              placeholder="发布跟进助手"
            />
          </Field>
          <Field label="简介（可选）">
            <Input
              value={newDesc}
              onChange={(e) => setNewDesc(e.target.value)}
              placeholder="负责推进发布与跟踪阻塞"
            />
          </Field>
          <Field label="标签（可选，逗号分隔）">
            <Input
              value={newTags}
              onChange={(e) => setNewTags(e.target.value)}
              placeholder="发布, 值守"
            />
          </Field>
          <Field label="默认运行时">
            <Select value={newRuntime} onValueChange={setNewRuntime} options={runtimeOptions} />
          </Field>
        </div>
      </Modal>

      {/* 新建协作群聊 / 拉飞书群弹窗 */}
      <Modal
        open={createRoomOpen}
        onClose={() => setCreateRoomOpen(false)}
        title="新建协作群聊 / 拉飞书群"
        subtitle="可组建站内多助手群，或选择飞书主账号将同事与多个独立飞书机器人一并拉入真实飞书群。"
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
              placeholder="支付重构作战群"
            />
          </Field>
          <Field label="群目标（写入共享黑板）">
            <Input
              value={newRoomGoal}
              onChange={(e) => setNewRoomGoal(e.target.value)}
              placeholder="推进重构并跟踪阻塞审批"
            />
          </Field>
          <Field label="选择加入的助手（可多选）">
            <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
              {bots.map((b) => {
                const picked = newRoomBots.includes(b.id);
                return (
                  <Button
                    key={b.id}
                    variant={picked ? "primary" : "secondary"}
                    size="sm"
                    onClick={() => handleToggleRoomBot(b.id)}
                  >
                    {picked && <Check size={12} strokeWidth={1.5} />} {b.name}
                  </Button>
                );
              })}
              {bots.length === 0 && (
                <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                  请先创建至少一个助手
                </span>
              )}
            </div>
          </Field>
          <Field label="关联工作流 ID（可选）">
            <Input
              value={newRoomFlowId}
              onChange={(e) => setNewRoomFlowId(e.target.value)}
              placeholder="flow-xxxxxxxx"
            />
          </Field>
          <Field label="同步拉起真实飞书群（可选）" hint="留空则仅创建 ZeroFlow 站内多助手群">
            <Select
              value={newRoomExtAcc}
              onValueChange={setNewRoomExtAcc}
              options={[
                { value: "", label: "仅站内群聊（不创建飞书群）" },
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
          <Field label="防循环委托最大跳数（max_bot_hops）">
            <Input
              value={newRoomMaxHops}
              onChange={(e) => setNewRoomMaxHops(e.target.value)}
              placeholder="3"
            />
          </Field>
        </div>
      </Modal>

      {/* bot.toml 原始配置编辑器 Modal */}
      <Modal
        open={tomlModalOpen}
        onClose={() => setTomlModalOpen(false)}
        title={detail ? `编辑 ${detail.config.id} 的 bot.toml` : "编辑 bot.toml"}
        subtitle="直接修改声明式配置原文，保存时自动执行结构与主键校验"
        footer={
          <>
            <Button variant="secondary" onClick={() => setTomlModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={tomlSaving}
              onClick={() => void handleSaveToml()}
            >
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
            style={{
              fontFamily: "var(--zf-font-mono)",
              fontSize: "var(--zf-text-xs)",
              lineHeight: 1.5,
            }}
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

      {/* 开机自启系统服务管理 Modal */}
      <Modal
        open={serviceModalOpen}
        onClose={() => setServiceModalOpen(false)}
        title="Daemon 开机自启服务"
        subtitle="将无头守护进程（zf daemon）注册为用户级后台服务，关闭窗口后仍保持 IM 连接与定时巡检"
        footer={
          <>
            <Button variant="secondary" onClick={() => setServiceModalOpen(false)}>
              关闭
            </Button>
            <Button
              variant="secondary"
              disabled={serviceBusy}
              onClick={() => void handleUninstallService()}
            >
              卸载自启服务
            </Button>
            <Button
              variant="primary"
              disabled={serviceBusy}
              onClick={() => void handleInstallService()}
            >
              {serviceBusy ? "处理中…" : "安装开机自启"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {serviceInfo ? (
            <>
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 4,
                  padding: "8px 10px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-canvas)",
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-secondary)",
                }}
              >
                <div>
                  平台 / 服务：{serviceInfo.platform} ·{" "}
                  <span style={{ fontFamily: "var(--zf-font-mono)", color: "var(--zf-text-primary)" }}>
                    {serviceInfo.service_name}
                  </span>
                </div>
                <div style={{ wordBreak: "break-all" }}>
                  配置路径：
                  <span style={{ fontFamily: "var(--zf-font-mono)" }}>{serviceInfo.config_path}</span>
                </div>
                <div>状态：{serviceInfo.message}</div>
              </div>
              {serviceInfo.rendered_config && (
                <pre
                  style={{
                    margin: 0,
                    padding: 10,
                    maxHeight: 280,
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
              {serviceBusy ? "加载服务配置预览中…" : "暂无配置预览信息"}
            </div>
          )}
        </div>
      </Modal>
    </div>
  );
}

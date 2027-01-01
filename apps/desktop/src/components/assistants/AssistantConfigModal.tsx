import { useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  Bot,
  Check,
  Copy,
  Cpu,
  FileCode2,
  FileText,
  GitBranch,
  Globe,
  HeartPulse,
  Link2,
  MessageSquare,
  Plug,
  Plus,
  Power,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
  Unplug,
  X,
} from "lucide-react";
import { api } from "../../api";
import { useI18n, type MessageKey } from "../../i18n";
import type {
  ActionItemRecord,
  AutonomyDecision,
  BotAuditLogRecord,
  BotAutonomyConfig,
  BotConfig,
  BotDetailView,
  BotWorkflowBindingMode,
  ChannelAccountRecord,
  ChannelPluginInfo,
  DmPolicy,
  GroupAccessPolicy,
  RuntimeView,
  WorkflowOptimizationReportDto,
} from "../../types";
import { LOCAL_HOST_ID, useHostStore } from "../../stores/hostStore";
import {
  formatReasoningEffortLabel,
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import {
  Badge,
  Button,
  Field,
  FollowRuntimeLabel,
  Input,
  ModelBrandLabel,
  RuntimeBrandLabel,
  Select,
  Textarea,
  toast,
} from "../ui";
import { BotAvatar } from "./BotAvatar";
import { BotAvatarEditor } from "./BotAvatarEditor";

type ConfigTabId =
  | "general"
  | "model"
  | "remote"
  | "memory"
  | "work_mode"
  | "workflows"
  | "channels"
  | "security";

type EditableAutonomyKey = Exclude<
  keyof BotAutonomyConfig,
  "delete_resources" | "custom"
>;

const NAV_ITEMS: Array<{
  id: ConfigTabId;
  labelKey: MessageKey;
  icon: typeof Bot;
}> = [
  { id: "general", labelKey: "assistants.config.general", icon: Bot },
  { id: "model", labelKey: "assistants.config.model", icon: Cpu },
  { id: "remote", labelKey: "assistants.config.remote", icon: Globe },
  { id: "memory", labelKey: "assistants.config.memory", icon: FileText },
  { id: "work_mode", labelKey: "assistants.config.workMode", icon: SlidersHorizontal },
  { id: "workflows", labelKey: "assistants.config.workflows", icon: GitBranch },
  { id: "channels", labelKey: "assistants.config.channels", icon: MessageSquare },
  { id: "security", labelKey: "assistants.config.security", icon: ShieldCheck },
];

const AUTONOMY_ACTION_ROWS: Array<{ key: EditableAutonomyKey; label: string }> = [
  { key: "start_workflow", label: "发起工作流" },
  { key: "steer_workflow", label: "调控运行中流" },
  { key: "submit_approval", label: "提交审批决策" },
  { key: "propose_workflow_edit", label: "生成工作流优化草案" },
  { key: "publish_workflow_edit", label: "发布工作流变更" },
  { key: "create_external_group", label: "拉起外部协作群" },
  { key: "send_external_message", label: "向外部通道发消息" },
  { key: "delegate_to_bot", label: "向其他助手委托任务" },
];

const AUTONOMY_DECISION_OPTIONS: Array<{ value: AutonomyDecision; label: string }> = [
  { value: "allow", label: "自动允许" },
  { value: "confirm", label: "需人工确认" },
  { value: "deny", label: "禁止" },
];

interface Props {
  open: boolean;
  onClose: () => void;
  initialTab?: ConfigTabId;
  hostId?: string;
  hostName?: string;
  detail: BotDetailView | null;
  runtimeConfigs: RuntimeView[];
  channelPlugins: ChannelPluginInfo[];
  channelAccounts: ChannelAccountRecord[];
  actions: ActionItemRecord[];
  auditLogs: BotAuditLogRecord[];
  onDetailChange: (next: BotDetailView) => void;
  onRefreshList: () => Promise<void>;
  onRefreshActions: () => Promise<void>;
  onRefreshAudit: () => Promise<void>;
  onRunHeartbeat: () => void;
  onCloneBot: () => void;
  onDeleteBot: () => void;
  onOpenTomlEditor: () => void;
  onOpenChannelSettings?: () => void;
}

/**
 * Antigravity 风格 Bot 宽幅配置大弹窗：
 * - 左侧纵向导航分 7 个清晰标签页，右侧宽敞工作区；
 * - 支持 Grok Bot 风格内置几何 SVG 头像与本地图片上传；
 * - IM 通道仅允许选择绑定全局 IM 账号，且单个全局账号最多绑定给一个助手。
 */
export function AssistantConfigModal({
  open,
  onClose,
  initialTab = "general",
  hostId = LOCAL_HOST_ID,
  hostName,
  detail,
  runtimeConfigs,
  channelPlugins,
  channelAccounts,
  actions,
  auditLogs,
  onDetailChange,
  onRefreshList,
  onRefreshActions,
  onRefreshAudit,
  onRunHeartbeat,
  onCloneBot,
  onDeleteBot,
  onOpenTomlEditor,
  onOpenChannelSettings,
}: Props) {
  // 所有 Hooks 置顶
  const { t } = useI18n();
  const [activeTab, setActiveTab] = useState<ConfigTabId>(initialTab);
  const [saving, setSaving] = useState(false);

  // 常规与头像
  const [nameDraft, setNameDraft] = useState("");
  const [descDraft, setDescDraft] = useState("");
  const [tagsDraft, setTagsDraft] = useState("");

  // 记忆
  const [selectedMemFile, setSelectedMemFile] = useState("SOUL.md");
  const [memContent, setMemContent] = useState("");
  const [memSaving, setMemSaving] = useState(false);

  // 工作模式自动化
  const [newRoutineCron, setNewRoutineCron] = useState("0 18 * * 5");
  const [newRoutinePrompt, setNewRoutinePrompt] = useState("");
  const [newTriggerEvents, setNewTriggerEvents] = useState("approval-updated, flow-updated");
  const [newTriggerCooldown, setNewTriggerCooldown] = useState("60");
  const [newTriggerPrompt, setNewTriggerPrompt] = useState("");

  // 工作流绑定与优化
  const [bindWfId, setBindWfId] = useState("*");
  const [bindWfMode, setBindWfMode] = useState<BotWorkflowBindingMode>("supervisor");
  const [bindNotifyTarget, setBindNotifyTarget] = useState("");
  const [optWfId, setOptWfId] = useState("demo-workflow");
  const [optInstruction, setOptInstruction] = useState("");
  const [optBusy, setOptBusy] = useState(false);
  const [optReport, setOptReport] = useState<WorkflowOptimizationReportDto | null>(null);

  // 全局 IM 账号绑定状态（不再允许在助手设置内新建/编辑自定义 IM 账号）
  const [chDmPolicy, setChDmPolicy] = useState<DmPolicy>("pairing");
  const [chGroupPolicy, setChGroupPolicy] = useState<GroupAccessPolicy>("allowlist");
  const [chBusy, setChBusy] = useState(false);
  const [bindExistingAccId, setBindExistingAccId] = useState("");

  // 行动项
  const [newActionTitle, setNewActionTitle] = useState("");
  // 自定义主机白名单模式显式展开态（避免从 local_only 切至 custom 时被 derived 立刻折叠回 local_only）
  const [customScopeOverride, setCustomScopeOverride] = useState(false);
  // 头像保存序号。换头像不走整页 saving，避免按钮禁用和文案切换把设置页闪一下。
  const avatarSaveSeq = useRef(0);
  const confirmedDetailRef = useRef(detail);
  const hostClient = useMemo(() => api.forHost(hostId), [hostId]);
  const { hosts: savedHosts } = useHostStore();
  const isRemoteBot = hostId !== LOCAL_HOST_ID;
  const resolvedHostLabel =
    hostName || (hostId === LOCAL_HOST_ID ? "本机" : savedHosts.find((h) => h.id === hostId)?.name ?? hostId);

  useEffect(() => {
    if (avatarSaveSeq.current === 0) confirmedDetailRef.current = detail;
  }, [detail]);

  useEffect(() => {
    if (open) setActiveTab(initialTab);
  }, [open, initialTab]);

  useEffect(() => {
    setCustomScopeOverride(false);
  }, [open, hostId, detail?.config.id]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  useEffect(() => {
    if (!detail) return;
    setNameDraft(detail.config.name);
    setDescDraft(detail.config.description);
    setTagsDraft(detail.config.tags.join(", "));
  }, [detail?.config.id, detail?.config.name, detail?.config.description, detail?.config.tags]);

  useEffect(() => {
    if (!open || !detail || activeTab !== "memory") return;
    let alive = true;
    hostClient
      .readBotMemoryFile(detail.config.id, selectedMemFile)
      .then((content) => {
        if (alive) setMemContent(content);
      })
      .catch(() => {
        if (alive) setMemContent("");
      });
    return () => {
      alive = false;
    };
  }, [open, activeTab, detail?.config.id, selectedMemFile, hostClient]);

  // 同步当前已绑定账号的私聊/群聊访问策略
  useEffect(() => {
    const active = detail?.config.channel_bindings[0];
    if (active) {
      setChDmPolicy(active.dm_policy);
      setChGroupPolicy(active.group_policy);
    } else {
      setChDmPolicy("pairing");
      setChGroupPolicy("allowlist");
    }
  }, [detail?.config.id, detail?.config.channel_bindings[0]?.account_id, detail?.config.channel_bindings[0]?.dm_policy, detail?.config.channel_bindings[0]?.group_policy]);

  const runtimeOptions = useMemo(
    () => [
      {
        value: "",
        label: <FollowRuntimeLabel label="自动选择已启用运行时" size={13} />,
        textLabel: "自动选择已启用运行时",
      },
      ...runtimeConfigs.map((r) => {
        const displayName = resolveRuntimeDisplayName(runtimeConfigs, r.runtime_id);
        return {
          value: r.runtime_id,
          label: <RuntimeBrandLabel runtimeId={r.runtime_id} label={displayName} size={14} />,
          textLabel: displayName,
        };
      }),
    ],
    [runtimeConfigs]
  );

  const activeRt = useMemo(() => {
    const id = detail?.config.execution.runtime_id ?? "";
    if (!id) return runtimeConfigs.find((r) => r.enabled) ?? null;
    return runtimeConfigs.find((r) => r.runtime_id === id) ?? null;
  }, [detail?.config.execution.runtime_id, runtimeConfigs]);

  const modelOptions = useMemo(() => {
    const models = activeRt?.scan?.models ?? [];
    return [
      {
        value: "",
        label: <FollowRuntimeLabel label="跟随运行时默认模型" size={13} />,
        textLabel: "跟随运行时默认模型",
      },
      ...models.map((m) => {
        const info = resolveModelDisplayInfo(runtimeConfigs, activeRt?.runtime_id, m.id);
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
    ];
  }, [activeRt, runtimeConfigs]);

  const effortOptions = useMemo(() => {
    const models = activeRt?.scan?.models ?? [];
    const curModelId = detail?.config.execution.model || activeRt?.default_model || "";
    const matched = models.find((m) => m.id === curModelId) ?? models[0] ?? null;
    const supported = matched?.supported_reasoning_efforts ?? [];
    const list = supported.length > 0 ? supported : ["low", "medium", "high"];
    return [
      { value: "", label: "跟随默认思考等级" },
      ...list.map((eff) => ({
        value: eff,
        label: formatReasoningEffortLabel(eff),
      })),
    ];
  }, [activeRt, detail?.config.execution.model]);

  const availableGlobalAccounts = useMemo(() => {
    if (!detail) return [];
    return channelAccounts.filter(
      (a) => !a.bound_bot_id || a.bound_bot_id === detail.config.id
    );
  }, [detail, channelAccounts]);

  const globalAccountSelectOptions = useMemo(() => {
    if (!detail) return [];
    return [
      { value: "", label: "选择全局 IM 账号" },
      ...channelAccounts.map((a) => {
        const pluginLabel =
          channelPlugins.find((p) => p.kind === a.kind)?.display_name ?? a.kind;
        const occupiedByOther = Boolean(
          a.bound_bot_id && a.bound_bot_id !== detail.config.id
        );
        const ownerLabel = a.bound_bot_name || a.bound_bot_id || "";
        return {
          value: a.id,
          disabled: occupiedByOther,
          label: occupiedByOther
            ? `${a.display_name}（${pluginLabel}）· 已绑定：${ownerLabel}`
            : `${a.display_name}（${pluginLabel}）`,
          textLabel: `${a.display_name} ${pluginLabel} ${ownerLabel}`,
        };
      }),
    ];
  }, [detail, channelAccounts, channelPlugins]);

  const knownHostOptions = useMemo(() => {
    const out: Array<{ value: string; label: string }> = [
      { value: LOCAL_HOST_ID, label: "本机" },
    ];
    const seen = new Set<string>([LOCAL_HOST_ID]);
    for (const h of savedHosts) {
      if (!seen.has(h.id)) {
        seen.add(h.id);
        out.push({ value: h.id, label: `${h.name}（${h.id}）` });
      }
    }
    const curDefault = detail?.config.remote?.default_target_host?.trim();
    if (curDefault && !seen.has(curDefault)) {
      seen.add(curDefault);
      out.push({ value: curDefault, label: `${curDefault}（当前配置）` });
    }
    return out;
  }, [savedHosts, detail?.config.remote?.default_target_host]);

  if (!open || !detail) return null;

  const currentNav = NAV_ITEMS.find((n) => n.id === activeTab) ?? NAV_ITEMS[0];
  const remoteConfig = detail.config.remote ?? {
    default_target_host: LOCAL_HOST_ID,
    allowed_hosts: [LOCAL_HOST_ID],
  };
  const derivedScopeMode: "local_only" | "all_hosts" | "custom" = remoteConfig.allowed_hosts.includes("*")
    ? "all_hosts"
    : remoteConfig.allowed_hosts.length === 1 && remoteConfig.allowed_hosts[0] === LOCAL_HOST_ID
      ? "local_only"
      : "custom";
  const remoteScopeMode: "local_only" | "all_hosts" | "custom" = customScopeOverride
    ? "custom"
    : derivedScopeMode;

  const persistConfig = async (next: BotConfig, okMsg?: string) => {
    setSaving(true);
    try {
      const updated = await hostClient.updateBotConfig(next);
      onDetailChange(updated);
      await onRefreshList();
      if (okMsg) toast.ok(okMsg);
    } catch (e) {
      toast.err(`保存配置失败：${String(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const persistAvatar = (avatar: string | null) => {
    const seq = ++avatarSaveSeq.current;
    const nextConfig = { ...detail.config, avatar };
    onDetailChange({ ...detail, config: nextConfig });
    void hostClient
      .updateBotConfig(nextConfig)
      .then((updated) => {
        if (seq !== avatarSaveSeq.current) return;
        avatarSaveSeq.current = 0;
        confirmedDetailRef.current = updated;
        onDetailChange(updated);
        void onRefreshList();
      })
      .catch((e) => {
        if (seq !== avatarSaveSeq.current) return;
        avatarSaveSeq.current = 0;
        if (confirmedDetailRef.current) onDetailChange(confirmedDetailRef.current);
        toast.err(`保存头像失败：${String(e)}`);
      });
  };

  const handleSaveGeneral = () => {
    void persistConfig(
      {
        ...detail.config,
        name: nameDraft.trim() || detail.config.id,
        description: descDraft.trim(),
        tags: tagsDraft
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
      },
      "已保存常规信息"
    );
  };

  const handleBindGlobalAccount = async () => {
    if (!bindExistingAccId) return;
    setChBusy(true);
    try {
      const updated = await hostClient.bindBotChannel(
        detail.config.id,
        bindExistingAccId,
        chDmPolicy,
        chGroupPolicy,
        true
      );
      onDetailChange(updated);
      setBindExistingAccId("");
      await onRefreshList();
      toast.ok("已绑定全局 IM 账号");
    } catch (e) {
      toast.err(`绑定失败：${String(e)}`);
    } finally {
      setChBusy(false);
    }
  };

  const handleUpdateBindingPolicy = async (
    accountId: string,
    nextDm: DmPolicy,
    nextGroup: GroupAccessPolicy
  ) => {
    setChBusy(true);
    try {
      const updated = await hostClient.bindBotChannel(
        detail.config.id,
        accountId,
        nextDm,
        nextGroup,
        true
      );
      onDetailChange(updated);
      await onRefreshList();
      toast.ok("已更新通道访问策略");
    } catch (e) {
      toast.err(`更新策略失败：${String(e)}`);
    } finally {
      setChBusy(false);
    }
  };

  const resolvePluginLabel = (kind: string) =>
    channelPlugins.find((p) => p.kind === kind)?.display_name ?? kind;

  const handleSaveMemory = async () => {
    setMemSaving(true);
    try {
      await hostClient.writeBotMemoryFile(detail.config.id, selectedMemFile, memContent);
      toast.ok(`已保存 ${selectedMemFile}`);
    } catch (e) {
      toast.err(`保存失败：${String(e)}`);
    } finally {
      setMemSaving(false);
    }
  };

  const handleBindWf = async () => {
    if (!bindWfId.trim()) return;
    try {
      const updated = await hostClient.bindBotWorkflow(detail.config.id, {
        id: `wb-${Date.now().toString(36).slice(-6)}`,
        workflow_id: bindWfId.trim(),
        mode: bindWfMode,
        workspace_id: null,
        description: "",
        events: bindWfMode === "supervisor" ? ["approval-updated", "flow-updated"] : [],
        schedule: null,
        notify_target: bindNotifyTarget.trim() || null,
        auto_create_room: false,
        enabled: true,
      });
      onDetailChange(updated);
      setBindNotifyTarget("");
      toast.ok("已绑定工作流");
    } catch (e) {
      toast.err(`绑定失败：${String(e)}`);
    }
  };

  const handleRunOptimize = async () => {
    if (!optWfId.trim()) return;
    setOptBusy(true);
    try {
      const rep = await hostClient.optimizeWorkflowWithBot({
        botId: detail.config.id,
        workflowId: optWfId.trim(),
        instruction: optInstruction.trim() || null,
      });
      setOptReport(rep);
      toast.ok(rep.validation_ok ? "已生成通过校验的优化草案" : "已生成优化草案（含校验警告）");
    } catch (e) {
      toast.err(`优化体检失败：${String(e)}`);
    } finally {
      setOptBusy(false);
    }
  };

  const handleAddAction = async () => {
    if (!newActionTitle.trim()) return;
    try {
      await hostClient.addActionItem({
        title: newActionTitle.trim(),
        priority: "p2",
        owner_kind: "bot",
        owner_ref: detail.config.id,
        creator_bot_id: detail.config.id,
      });
      setNewActionTitle("");
      await onRefreshActions();
      toast.ok("已新增行动项");
    } catch (e) {
      toast.err(`新增失败：${String(e)}`);
    }
  };

  return (
    <div className="zf-bot-modal-backdrop" onClick={onClose}>
      <div
        className="zf-bot-modal"
        role="dialog"
        aria-modal="true"
        aria-label={`${detail.config.name} 设置`}
        onClick={(e) => e.stopPropagation()}
      >
        {/* 左侧纵向标签导航（参考 Antigravity 设置页） */}
        <nav className="zf-bot-modal-nav" aria-label="助手设置分区">
          <div className="zf-bot-modal-nav-head">
            <BotAvatar
              botId={detail.config.id}
              avatar={detail.config.avatar}
              size={34}
              title={detail.config.name}
            />
            <div className="zf-bot-modal-nav-titles">
              <span className="zf-bot-modal-nav-name">{detail.config.name}</span>
              <span className="zf-bot-modal-nav-id">
                {detail.config.id}
                {isRemoteBot ? ` · ${resolvedHostLabel}` : ""}
              </span>
            </div>
          </div>

          <div className="zf-bot-modal-nav-list">
            {NAV_ITEMS.map((item) => {
              const Icon = item.icon;
              const active = activeTab === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`zf-bot-modal-nav-item ${active ? "is-active" : ""}`.trim()}
                  onClick={() => setActiveTab(item.id)}
                >
                  <Icon size={14} strokeWidth={1.5} />
                  <span>{t(item.labelKey)}</span>
                </button>
              );
            })}
          </div>
        </nav>

        {/* 右侧宽敞配置内容区 */}
        <section className="zf-bot-modal-main">
          <header className="zf-bot-modal-head">
            <div className="zf-bot-modal-title-group">
              <span className="zf-bot-modal-title">{t(currentNav.labelKey)}</span>
            </div>
            <Button
              variant="ghost"
              size="icon"
              title="关闭设置"
              aria-label="关闭设置"
              onClick={onClose}
            >
              <X size={16} strokeWidth={1.5} />
            </Button>
          </header>

          <div className="zf-bot-modal-body">
            {activeTab === "general" && (
              <>
                <BotAvatarEditor
                  botId={detail.config.id}
                  title={detail.config.name}
                  avatar={detail.config.avatar}
                  disabled={saving}
                  onChange={persistAvatar}
                />

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-field-grid-2">
                    <Field label="显示名称">
                      <Input value={nameDraft} onChange={(e) => setNameDraft(e.target.value)} />
                    </Field>
                    <Field label="标签（逗号分隔）">
                      <Input
                        value={tagsDraft}
                        onChange={(e) => setTagsDraft(e.target.value)}
                        placeholder="ops, release"
                      />
                    </Field>
                  </div>
                  <Field label="简介">
                    <Textarea
                      rows={2}
                      value={descDraft}
                      onChange={(e) => setDescDraft(e.target.value)}
                      placeholder="简述职责"
                    />
                  </Field>
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <div className="zf-asst-quick-actions">
                      <Button variant="secondary" size="sm" onClick={onRunHeartbeat}>
                        <HeartPulse size={13} strokeWidth={1.5} /> 自检
                      </Button>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => {
                          void hostClient
                            .setBotEnabled(detail.config.id, !detail.config.enabled)
                            .then(onDetailChange)
                            .then(onRefreshList);
                        }}
                      >
                        <Power size={13} strokeWidth={1.5} /> {detail.config.enabled ? "停用" : "启用"}
                      </Button>
                      <Button variant="secondary" size="sm" onClick={onCloneBot}>
                        <Copy size={13} strokeWidth={1.5} /> 克隆
                      </Button>
                      <Button variant="danger" size="sm" onClick={onDeleteBot}>
                        <Trash2 size={13} strokeWidth={1.5} /> 删除
                      </Button>
                    </div>
                    <Button variant="primary" size="sm" disabled={saving} onClick={handleSaveGeneral}>
                      {saving ? "保存中…" : "保存常规信息"}
                    </Button>
                  </div>
                </div>
              </>
            )}

            {activeTab === "model" && (
              <div className="zf-bot-modal-card">
                <Field label="默认运行时">
                  <Select
                    value={detail.config.execution.runtime_id ?? ""}
                    disabled={saving}
                    onValueChange={(v) => {
                      void persistConfig(
                        {
                          ...detail.config,
                          execution: {
                            ...detail.config.execution,
                            runtime_id: v || null,
                            model: null,
                            reasoning_effort: null,
                          },
                        },
                        "已切换运行时"
                      );
                    }}
                    options={runtimeOptions}
                  />
                </Field>
                <div className="zf-asst-field-grid-2">
                  <Field label="默认模型">
                    <Select
                      value={detail.config.execution.model ?? ""}
                      disabled={saving}
                      onValueChange={(v) => {
                        void persistConfig(
                          {
                            ...detail.config,
                            execution: { ...detail.config.execution, model: v || null },
                          },
                          "已更新默认模型"
                        );
                      }}
                      options={modelOptions}
                    />
                  </Field>
                  <Field label="思考等级">
                    <Select
                      value={detail.config.execution.reasoning_effort ?? ""}
                      disabled={saving}
                      onValueChange={(v) => {
                        void persistConfig(
                          {
                            ...detail.config,
                            execution: { ...detail.config.execution, reasoning_effort: v || null },
                          },
                          "已更新思考等级"
                        );
                      }}
                      options={effortOptions}
                    />
                  </Field>
                </div>
                <div className="zf-asst-field-grid-2">
                  <Field label="工作目录模式">
                    <Select
                      value={detail.config.execution.working_dir_mode}
                      disabled={saving}
                      onValueChange={(v) => {
                        void persistConfig(
                          {
                            ...detail.config,
                            execution: { ...detail.config.execution, working_dir_mode: v },
                          },
                          "已更新工作目录模式"
                        );
                      }}
                      options={[
                        { value: "bot_home", label: "助手专属目录" },
                        { value: "workspace", label: "关联项目工作区" },
                      ]}
                    />
                  </Field>
                  <Field label="最大并发任务数">
                    <Input
                      type="number"
                      min={1}
                      max={8}
                      value={String(detail.config.execution.max_concurrent_runs)}
                      onChange={(e) => {
                        const n = Math.max(1, Math.min(8, Number.parseInt(e.target.value, 10) || 1));
                        void persistConfig(
                          {
                            ...detail.config,
                            execution: { ...detail.config.execution, max_concurrent_runs: n },
                          },
                          "已更新并发上限"
                        );
                      }}
                    />
                  </Field>
                </div>
              </div>
            )}

            {activeTab === "remote" && (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>所属宿主主机</span>
                    <Badge variant={isRemoteBot ? "info" : "neutral"}>
                      {resolvedHostLabel}
                    </Badge>
                  </div>
                  <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                    此助手的配置文件（bot.toml）、长期记忆与会话记录持久化存储在{" "}
                    <span className="zf-mono">{hostId}</span> 上；修改将直接写入该主机。
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <Field
                    label="默认执行目标主机"
                    hint="未显式指定目标时默认调度此主机"
                  >
                    <Select
                      value={remoteConfig.default_target_host}
                      disabled={saving}
                      onValueChange={(nextDefault) => {
                        const alreadyAllowed =
                          remoteConfig.allowed_hosts.includes("*") ||
                          remoteConfig.allowed_hosts.includes(nextDefault);
                        const nextAllowed = alreadyAllowed
                          ? remoteConfig.allowed_hosts
                          : Array.from(new Set([...remoteConfig.allowed_hosts, nextDefault]));
                        if (!alreadyAllowed) {
                          setCustomScopeOverride(true);
                        }
                        void persistConfig(
                          {
                            ...detail.config,
                            remote: {
                              default_target_host: nextDefault,
                              allowed_hosts: nextAllowed,
                            },
                          },
                          alreadyAllowed
                            ? "已更新默认执行主机"
                            : "已更新默认执行主机并加入白名单"
                        );
                      }}
                      options={knownHostOptions}
                    />
                  </Field>

                  <Field
                    label="允许调度的主机范围"
                    hint="超出白名单的调度将被拦截，不回退本机"
                  >
                    <Select
                      value={remoteScopeMode}
                      disabled={saving}
                      onValueChange={(mode) => {
                        if (mode === "custom") {
                          setCustomScopeOverride(true);
                          if (derivedScopeMode === "local_only") {
                            // 最小权限原则：仅保留 local，绝不静默放行全部已保存主机
                            toast.ok("已切换为自定义范围，请显式勾选允许调度的主机");
                            return;
                          }
                          if (derivedScopeMode === "all_hosts") {
                            // 最小权限原则：从 * 收窄为仅保留 local 与当前默认执行主机
                            const minAllowed = Array.from(
                              new Set(
                                [LOCAL_HOST_ID, remoteConfig.default_target_host].filter(Boolean)
                              )
                            );
                            const nextDefault = minAllowed.includes(remoteConfig.default_target_host)
                              ? remoteConfig.default_target_host
                              : LOCAL_HOST_ID;
                            void persistConfig(
                              {
                                ...detail.config,
                                remote: {
                                  default_target_host: nextDefault,
                                  allowed_hosts: minAllowed,
                                },
                              },
                              "已收窄为自定义范围，请按需勾选允许调度的主机"
                            );
                          }
                          return;
                        }
                        setCustomScopeOverride(false);
                        const nextAllowed = mode === "local_only" ? [LOCAL_HOST_ID] : ["*"];
                        const nextDefault =
                          nextAllowed.includes("*") ||
                          nextAllowed.includes(remoteConfig.default_target_host)
                            ? remoteConfig.default_target_host
                            : LOCAL_HOST_ID;
                        void persistConfig(
                          {
                            ...detail.config,
                            remote: {
                              default_target_host: nextDefault,
                              allowed_hosts: nextAllowed,
                            },
                          },
                          "已更新允许调度的主机范围"
                        );
                      }}
                      options={[
                        { value: "local_only", label: "仅本机" },
                        { value: "all_hosts", label: "全部在线与已保存主机（*）" },
                        { value: "custom", label: "自定义勾选主机" },
                      ]}
                    />
                  </Field>

                  {remoteScopeMode === "custom" && (
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                      {knownHostOptions.map((opt) => {
                        const checked = remoteConfig.allowed_hosts.includes(opt.value);
                        const isDefaultHost = opt.value === remoteConfig.default_target_host;
                        return (
                          <Button
                            key={opt.value}
                            variant={checked ? "primary" : "secondary"}
                            size="sm"
                            disabled={saving}
                            title={
                              isDefaultHost && checked
                                ? "当前默认执行主机（取消时将自动回退默认主机或需先切换）"
                                : undefined
                            }
                            onClick={() => {
                              if (checked) {
                                const nextAllowed = remoteConfig.allowed_hosts.filter(
                                  (h) => h !== opt.value
                                );
                                if (nextAllowed.length === 0) {
                                  toast.err("白名单至少保留 1 台允许调度的主机");
                                  return;
                                }
                                let nextDefault = remoteConfig.default_target_host;
                                let okMsg = "已更新主机白名单";
                                if (isDefaultHost) {
                                  if (nextAllowed.includes(LOCAL_HOST_ID)) {
                                    nextDefault = LOCAL_HOST_ID;
                                    okMsg = "已移除原默认主机，默认执行主机已回退为本机";
                                  } else {
                                    toast.err("请先切换默认执行主机后再取消勾选");
                                    return;
                                  }
                                }
                                void persistConfig(
                                  {
                                    ...detail.config,
                                    remote: {
                                      default_target_host: nextDefault,
                                      allowed_hosts: nextAllowed,
                                    },
                                  },
                                  okMsg
                                );
                                return;
                              }
                              const nextAllowed = Array.from(
                                new Set([...remoteConfig.allowed_hosts, opt.value])
                              );
                              void persistConfig(
                                {
                                  ...detail.config,
                                  remote: {
                                    ...remoteConfig,
                                    allowed_hosts: nextAllowed,
                                  },
                                },
                                "已更新主机白名单"
                              );
                            }}
                          >
                            {isDefaultHost ? `${opt.label} · 默认` : opt.label}
                          </Button>
                        );
                      })}
                    </div>
                  )}
                </div>
              </>
            )}

            {activeTab === "memory" && (
              <div className="zf-bot-modal-card" style={{ flex: 1 }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <div style={{ width: 220 }}>
                    <Select
                      value={selectedMemFile}
                      onValueChange={setSelectedMemFile}
                      options={(detail.memory_files.length > 0
                        ? detail.memory_files
                        : ["SOUL.md", "MEMORY.md", "HEARTBEAT.md"]
                      ).map((f) => ({ value: f, label: f }))}
                    />
                  </div>
                  <Button variant="primary" size="sm" disabled={memSaving} onClick={() => void handleSaveMemory()}>
                    {memSaving ? "保存中…" : `保存 ${selectedMemFile}`}
                  </Button>
                </div>
                <Textarea
                  rows={16}
                  value={memContent}
                  onChange={(e) => setMemContent(e.target.value)}
                  style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)", lineHeight: 1.55 }}
                />
              </div>
            )}

            {activeTab === "work_mode" && (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-switch-row">
                    <span>被动响应（私聊 / 群聊消息触发）</span>
                    <Button
                      variant={detail.config.work_mode.reactive ? "primary" : "secondary"}
                      size="sm"
                      onClick={() => {
                        void hostClient
                          .setBotMode(detail.config.id, { reactive: !detail.config.work_mode.reactive })
                          .then(onDetailChange);
                      }}
                    >
                      {detail.config.work_mode.reactive ? "已开启" : "已关闭"}
                    </Button>
                  </div>
                  <div className="zf-asst-switch-row">
                    <span>Heartbeat 周期自检</span>
                    <Button
                      variant={detail.config.work_mode.heartbeat.enabled ? "primary" : "secondary"}
                      size="sm"
                      onClick={() => {
                        void hostClient
                          .setBotMode(detail.config.id, {
                            heartbeat_enabled: !detail.config.work_mode.heartbeat.enabled,
                            heartbeat_interval_secs: detail.config.work_mode.heartbeat.interval_secs || 900,
                          })
                          .then(onDetailChange);
                      }}
                    >
                      {detail.config.work_mode.heartbeat.enabled ? "已开启" : "已关闭"}
                    </Button>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>定时例程（{detail.config.work_mode.routines.length}）</span>
                  </div>
                  {detail.config.work_mode.routines.map((r) => (
                    <div key={r.id} className="zf-asst-list-row">
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)" }}>
                          {r.cron} · {r.timezone}
                        </div>
                        <div style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                          {r.prompt}
                        </div>
                      </div>
                      <Button
                        variant="ghost"
                        size="icon"
                        title={`删除例程 ${r.id}`}
                        aria-label={`删除例程 ${r.id}`}
                        onClick={() => {
                          void persistConfig(
                            {
                              ...detail.config,
                              work_mode: {
                                ...detail.config.work_mode,
                                routines: detail.config.work_mode.routines.filter((x) => x.id !== r.id),
                              },
                            },
                            "已删除定时例程"
                          );
                        }}
                      >
                        <Trash2 size={13} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                  <div className="zf-asst-field-grid-2">
                    <Input
                      value={newRoutineCron}
                      onChange={(e) => setNewRoutineCron(e.target.value)}
                      placeholder="Cron（如 0 18 * * 5）"
                    />
                    <Input
                      value={newRoutinePrompt}
                      onChange={(e) => setNewRoutinePrompt(e.target.value)}
                      placeholder="执行提示词"
                    />
                  </div>
                  <div>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => {
                        if (!newRoutineCron.trim() || !newRoutinePrompt.trim()) return;
                        void persistConfig(
                          {
                            ...detail.config,
                            work_mode: {
                              ...detail.config.work_mode,
                              routines: [
                                ...detail.config.work_mode.routines,
                                {
                                  id: `routine-${Date.now().toString(36).slice(-5)}`,
                                  cron: newRoutineCron.trim(),
                                  timezone: "Asia/Shanghai",
                                  prompt: newRoutinePrompt.trim(),
                                  deliver_to: [],
                                  profile: "background",
                                  enabled: true,
                                },
                              ],
                            },
                          },
                          "已新增定时例程"
                        );
                        setNewRoutinePrompt("");
                      }}
                    >
                      <Plus size={13} strokeWidth={1.5} /> 新增例程
                    </Button>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>事件触发器（{detail.config.work_mode.event_triggers.length}）</span>
                  </div>
                  {detail.config.work_mode.event_triggers.map((t) => (
                    <div key={t.id} className="zf-asst-list-row">
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)" }}>
                          {t.events.join(", ")} · 冷却 {t.cooldown_secs}s
                        </div>
                        <div style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                          {t.action_prompt}
                        </div>
                      </div>
                      <Button
                        variant="ghost"
                        size="icon"
                        title={`删除触发器 ${t.id}`}
                        aria-label={`删除触发器 ${t.id}`}
                        onClick={() => {
                          void persistConfig(
                            {
                              ...detail.config,
                              work_mode: {
                                ...detail.config.work_mode,
                                event_triggers: detail.config.work_mode.event_triggers.filter(
                                  (x) => x.id !== t.id
                                ),
                              },
                            },
                            "已删除事件触发器"
                          );
                        }}
                      >
                        <Trash2 size={13} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                  <Input
                    value={newTriggerEvents}
                    onChange={(e) => setNewTriggerEvents(e.target.value)}
                    placeholder="事件模式（逗号分隔，如 approval-updated, flow-updated）"
                  />
                  <div className="zf-asst-field-grid-2">
                    <Input
                      value={newTriggerCooldown}
                      onChange={(e) => setNewTriggerCooldown(e.target.value)}
                      placeholder="冷却秒数"
                    />
                    <Input
                      value={newTriggerPrompt}
                      onChange={(e) => setNewTriggerPrompt(e.target.value)}
                      placeholder="触发提示词"
                    />
                  </div>
                  <div>
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => {
                        const events = newTriggerEvents
                          .split(",")
                          .map((s) => s.trim())
                          .filter(Boolean);
                        if (events.length === 0 || !newTriggerPrompt.trim()) return;
                        void persistConfig(
                          {
                            ...detail.config,
                            work_mode: {
                              ...detail.config.work_mode,
                              event_triggers: [
                                ...detail.config.work_mode.event_triggers,
                                {
                                  id: `evt-${Date.now().toString(36).slice(-5)}`,
                                  source: "zeroflow_event",
                                  events,
                                  action_prompt: newTriggerPrompt.trim(),
                                  cooldown_secs: Math.max(0, Number.parseInt(newTriggerCooldown, 10) || 60),
                                  enabled: true,
                                },
                              ],
                            },
                          },
                          "已新增事件触发器"
                        );
                        setNewTriggerPrompt("");
                      }}
                    >
                      <Plus size={13} strokeWidth={1.5} /> 新增触发器
                    </Button>
                  </div>
                </div>
              </>
            )}

            {activeTab === "workflows" && (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>已绑定工作流（{detail.config.workflow_bindings.length}）</span>
                  </div>
                  {detail.config.workflow_bindings.map((wb) => (
                    <div key={wb.id} className="zf-asst-list-row">
                      <span>
                        {wb.workflow_id} · {wb.mode}
                        {wb.notify_target ? ` · ${wb.notify_target}` : ""}
                      </span>
                      <Button
                        variant="ghost"
                        size="icon"
                        title="解绑工作流"
                        aria-label="解绑工作流"
                        onClick={() => {
                          void hostClient.unbindBotWorkflow(detail.config.id, wb.id).then(onDetailChange);
                        }}
                      >
                        <Trash2 size={13} strokeWidth={1.5} />
                      </Button>
                    </div>
                  ))}
                  <div className="zf-asst-field-grid-2">
                    <Input value={bindWfId} onChange={(e) => setBindWfId(e.target.value)} placeholder="工作流 ID 或 *" />
                    <Select
                      value={bindWfMode}
                      onValueChange={(v) => setBindWfMode(v as BotWorkflowBindingMode)}
                      options={[
                        { value: "trigger", label: "触发执行" },
                        { value: "supervisor", label: "监护审批" },
                        { value: "optimizer", label: "定期优化" },
                      ]}
                    />
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <Input
                      value={bindNotifyTarget}
                      onChange={(e) => setBindNotifyTarget(e.target.value)}
                      placeholder="通知目标（可选）"
                    />
                    <Button variant="secondary" size="sm" onClick={() => void handleBindWf()}>
                      <Link2 size={13} strokeWidth={1.5} /> 绑定
                    </Button>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>工作流优化体检</span>
                  </div>
                  <div className="zf-asst-field-grid-2">
                    <Input value={optWfId} onChange={(e) => setOptWfId(e.target.value)} placeholder="目标工作流 ID" />
                    <Input
                      value={optInstruction}
                      onChange={(e) => setOptInstruction(e.target.value)}
                      placeholder="优化诉求（可选）"
                    />
                  </div>
                  <div>
                    <Button variant="secondary" size="sm" disabled={optBusy} onClick={() => void handleRunOptimize()}>
                      <Activity size={13} strokeWidth={1.5} /> {optBusy ? "体检中…" : "运行优化体检"}
                    </Button>
                  </div>
                  {optReport && (
                    <div className="zf-room-blackboard-card">
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <Badge variant={optReport.validation_ok ? "ok" : "err"}>
                          {optReport.validation_ok ? "DAG 校验通过" : "校验未通过"}
                        </Badge>
                        <span className="zf-tabular">
                          首次通过率 {(optReport.audit_first_pass_rate * 100).toFixed(0)}% · RSI {optReport.open_rsi_proposals}
                        </span>
                      </div>
                      <div>{optReport.summary}</div>
                    </div>
                  )}
                </div>
              </>
            )}

            {activeTab === "channels" && (() => {
              const activeBinding = detail.config.channel_bindings[0] ?? null;
              return (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>已绑定全局 IM 账号（{activeBinding ? "1 / 1" : "0 / 1"}）</span>
                    {onOpenChannelSettings && (
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => {
                          onClose();
                          onOpenChannelSettings();
                        }}
                      >
                        管理全局 IM 账号
                      </Button>
                    )}
                  </div>
                  {!activeBinding ? (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      当前助手尚未绑定 IM 账号。IM 账号统一在「设置 → IM 通道与配对」中创建与维护，每个全局账号仅可被一个助手独占绑定。
                    </div>
                  ) : (
                    (() => {
                      const cb = activeBinding;
                      const acc = channelAccounts.find((a) => a.id === cb.account_id);
                      return (
                        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                          <div key={cb.account_id} className="zf-asst-list-row">
                            <div style={{ minWidth: 0, display: "flex", flexDirection: "column", gap: 2 }}>
                              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                <span style={{ fontWeight: 500, color: "var(--zf-text-primary)" }}>
                                  {acc?.display_name ?? cb.account_id}
                                </span>
                                {acc && <Badge variant="info">{resolvePluginLabel(acc.kind)}</Badge>}
                                <Badge
                                  variant={
                                    acc?.status === "connected"
                                      ? "ok"
                                      : acc?.status === "error"
                                        ? "err"
                                        : "neutral"
                                  }
                                >
                                  {acc?.status === "connected"
                                    ? "已连接"
                                    : acc?.status === "ready"
                                      ? "就绪"
                                      : acc?.status === "error"
                                        ? "异常"
                                        : "未连接"}
                                </Badge>
                                {acc && (
                                  <Badge variant={acc.secret_ref.startsWith("vault:") ? "ok" : "neutral"}>
                                    {acc.secret_ref.startsWith("vault:") ? "加密托管" : "环境变量"}
                                  </Badge>
                                )}
                              </div>
                              <span
                                style={{
                                  fontSize: "var(--zf-text-2xs)",
                                  color: "var(--zf-text-muted)",
                                  fontFamily: "var(--zf-font-mono)",
                                }}
                              >
                                {cb.account_id}
                              </span>
                            </div>
                            <div style={{ display: "inline-flex", gap: 4, flexShrink: 0 }}>
                              {acc && (
                                <Button
                                  variant="secondary"
                                  size="sm"
                                  disabled={chBusy}
                                  onClick={() => {
                                    setChBusy(true);
                                    const task =
                                      acc.status === "connected"
                                        ? hostClient.disconnectChannelAccount(acc.id)
                                        : hostClient.connectChannelAccount(acc.id);
                                    void task
                                      .then(async () => {
                                        await onRefreshList();
                                        toast.ok(acc.status === "connected" ? "已断开连接" : "已建立长连接");
                                      })
                                      .catch((e) => toast.err(`操作失败：${String(e)}`))
                                      .finally(() => setChBusy(false));
                                  }}
                                >
                                  {acc.status === "connected" ? (
                                    <>
                                      <Unplug size={12} strokeWidth={1.5} /> 断开
                                    </>
                                  ) : (
                                    <>
                                      <Plug size={12} strokeWidth={1.5} /> 连接
                                    </>
                                  )}
                                </Button>
                              )}
                              <Button
                                variant="ghost"
                                size="icon"
                                title="解绑此账号"
                                aria-label="解绑此账号"
                                disabled={chBusy}
                                onClick={() => {
                                  void hostClient
                                    .unbindBotChannel(detail.config.id, cb.account_id)
                                    .then(onDetailChange)
                                    .then(onRefreshList)
                                    .then(() => toast.ok("已解绑全局 IM 账号"))
                                    .catch((e) => toast.err(`解绑失败：${String(e)}`));
                                }}
                              >
                                <Trash2 size={13} strokeWidth={1.5} />
                              </Button>
                            </div>
                          </div>

                          <div className="zf-asst-field-grid-2">
                            <Field label="私聊访问策略">
                              <Select
                                value={cb.dm_policy}
                                disabled={chBusy}
                                onValueChange={(v) =>
                                  void handleUpdateBindingPolicy(
                                    cb.account_id,
                                    v as DmPolicy,
                                    cb.group_policy
                                  )
                                }
                                options={[
                                  { value: "pairing", label: "配对码审批" },
                                  { value: "allowlist", label: "白名单" },
                                  { value: "open", label: "全部开放" },
                                  { value: "disabled", label: "关闭私聊" },
                                ]}
                              />
                            </Field>
                            <Field label="群聊访问策略">
                              <Select
                                value={cb.group_policy}
                                disabled={chBusy}
                                onValueChange={(v) =>
                                  void handleUpdateBindingPolicy(
                                    cb.account_id,
                                    cb.dm_policy,
                                    v as GroupAccessPolicy
                                  )
                                }
                                options={[
                                  { value: "allowlist", label: "白名单" },
                                  { value: "open", label: "全部开放" },
                                  { value: "disabled", label: "关闭群聊" },
                                ]}
                              />
                            </Field>
                          </div>
                        </div>
                      );
                    })()
                  )}
                </div>

                {!activeBinding && (
                  <div className="zf-bot-modal-card">
                    <div className="zf-asst-section-title">
                      <span>绑定全局 IM 账号</span>
                    </div>
                    {channelAccounts.length === 0 || availableGlobalAccounts.length === 0 ? (
                      <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                        <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                          {channelAccounts.length === 0
                            ? "当前尚未配置任何全局 IM 账号。请前往「设置 → IM 通道与配对」添加账号后再返回绑定。"
                            : "所有全局 IM 账号均已被其他助手独占绑定。如需为本助手接入 IM，请先在「设置 → IM 通道与配对」新建全局账号，或在其他助手处解绑。"}
                        </div>
                        {channelAccounts.length > 0 && (
                          <div style={{ maxWidth: 460 }}>
                            <Select
                              value=""
                              onValueChange={() => {}}
                              options={globalAccountSelectOptions}
                            />
                          </div>
                        )}
                        {onOpenChannelSettings && (
                          <div>
                            <Button
                              variant="secondary"
                              size="sm"
                              onClick={() => {
                                onClose();
                                onOpenChannelSettings();
                              }}
                            >
                              <Link2 size={13} strokeWidth={1.5} /> 前往设置管理全局 IM 账号
                            </Button>
                          </div>
                        )}
                      </div>
                    ) : (
                      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                        <Field
                          label="选择全局 IM 账号"
                          hint="已被其他助手绑定的账号将显示占用状态且不可重复选择"
                        >
                          <Select
                            value={bindExistingAccId}
                            onValueChange={setBindExistingAccId}
                            options={globalAccountSelectOptions}
                          />
                        </Field>
                        <div className="zf-asst-field-grid-2">
                          <Field label="私聊访问策略">
                            <Select
                              value={chDmPolicy}
                              onValueChange={(v) => setChDmPolicy(v as DmPolicy)}
                              options={[
                                { value: "pairing", label: "配对码审批" },
                                { value: "allowlist", label: "白名单" },
                                { value: "open", label: "全部开放" },
                                { value: "disabled", label: "关闭私聊" },
                              ]}
                            />
                          </Field>
                          <Field label="群聊访问策略">
                            <Select
                              value={chGroupPolicy}
                              onValueChange={(v) => setChGroupPolicy(v as GroupAccessPolicy)}
                              options={[
                                { value: "allowlist", label: "白名单" },
                                { value: "open", label: "全部开放" },
                                { value: "disabled", label: "关闭群聊" },
                              ]}
                            />
                          </Field>
                        </div>
                        <div>
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={chBusy || !bindExistingAccId}
                            onClick={() => void handleBindGlobalAccount()}
                          >
                            <ShieldCheck size={13} strokeWidth={1.5} />{" "}
                            {chBusy ? "绑定中…" : "绑定全局账号"}
                          </Button>
                        </div>
                      </div>
                    )}
                  </div>
                )}
              </>
              );
            })()}

            {activeTab === "security" && (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>自主权策略矩阵</span>
                    <Button variant="ghost" size="sm" onClick={onOpenTomlEditor}>
                      <FileCode2 size={13} strokeWidth={1.5} /> 编辑 bot.toml 原文
                    </Button>
                  </div>
                  {AUTONOMY_ACTION_ROWS.map((row) => (
                    <div key={row.key} className="zf-asst-switch-row">
                      <span title={row.key}>{row.label}</span>
                      <div style={{ width: 132, flexShrink: 0 }}>
                        <Select
                          value={detail.config.autonomy[row.key] ?? "confirm"}
                          disabled={saving}
                          onValueChange={(v) => {
                            void persistConfig(
                              {
                                ...detail.config,
                                autonomy: {
                                  ...detail.config.autonomy,
                                  [row.key]: v as AutonomyDecision,
                                },
                              },
                              "已更新自主权策略"
                            );
                          }}
                          options={AUTONOMY_DECISION_OPTIONS}
                        />
                      </div>
                    </div>
                  ))}
                  <div className="zf-asst-switch-row">
                    <span>删除资源等破坏性操作</span>
                    <Badge variant="err">L3 硬底线：禁止自动执行</Badge>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>行动项（{actions.filter((a) => a.status !== "done").length}）</span>
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <Input
                      value={newActionTitle}
                      onChange={(e) => setNewActionTitle(e.target.value)}
                      placeholder="记一条待办行动项…"
                    />
                    <Button
                      variant="primary"
                      size="icon"
                      title="新增行动项"
                      aria-label="新增行动项"
                      onClick={() => void handleAddAction()}
                    >
                      <Plus size={13} strokeWidth={1.5} />
                    </Button>
                  </div>
                  {actions.map((a) => (
                    <div key={a.id} className="zf-asst-list-row">
                      <span style={{ textDecoration: a.status === "done" ? "line-through" : "none" }}>
                        {a.title}
                      </span>
                      {a.status !== "done" && (
                        <Button
                          variant="ghost"
                          size="icon"
                          title="标记完成"
                          aria-label="标记完成"
                          onClick={() => {
                            void hostClient.doneActionItem(a.id).then(onRefreshActions);
                          }}
                        >
                          <Check size={12} strokeWidth={1.5} />
                        </Button>
                      )}
                    </div>
                  ))}
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>策略审计日志（{auditLogs.length}）</span>
                    <Button variant="ghost" size="sm" onClick={() => void onRefreshAudit()}>
                      刷新日志
                    </Button>
                  </div>
                  {auditLogs.length === 0 ? (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      暂无审计记录
                    </div>
                  ) : (
                    auditLogs.slice(0, 20).map((log) => (
                      <div key={log.id} className="zf-asst-list-row">
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-2xs)" }}>
                            {log.action} · {log.risk_level}
                          </div>
                          <div style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                            {log.payload_summary}
                          </div>
                        </div>
                        <Badge
                          variant={
                            log.decision === "allow"
                              ? "ok"
                              : log.decision === "deny"
                                ? "err"
                                : "warn"
                          }
                        >
                          {log.decision}
                        </Badge>
                      </div>
                    ))
                  )}
                </div>
              </>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}

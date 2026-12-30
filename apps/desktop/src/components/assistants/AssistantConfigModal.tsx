import { useEffect, useMemo, useRef, useState } from "react";
import {
  Bot,
  Check,
  Copy,
  Cpu,
  FileCode2,
  FileText,
  GitBranch,
  HeartPulse,
  Link2,
  MessageSquare,
  Pencil,
  Plug,
  Plus,
  Power,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Trash2,
  Unplug,
  Upload,
  X,
} from "lucide-react";
import { api } from "../../api";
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
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import { Badge, Button, Field, Input, Select, Textarea, toast } from "../ui";
import {
  BOT_AVATAR_PRESETS,
  BotAvatar,
  compressImageFileToDataUrl,
  isImageAvatar,
} from "./BotAvatar";

type ConfigTabId =
  | "general"
  | "model"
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
  label: string;
  desc: string;
  icon: typeof Bot;
}> = [
  { id: "general", label: "常规与头像", desc: "名称、简介、自定义头像与生命周期操作", icon: Bot },
  { id: "model", label: "模型与执行", desc: "运行时、默认模型、推理强度与并发", icon: Cpu },
  { id: "memory", label: "人设与记忆", desc: "SOUL.md、长期记忆与自检清单", icon: FileText },
  { id: "work_mode", label: "工作模式", desc: "被动响应、Heartbeat、定时例程与事件触发", icon: SlidersHorizontal },
  { id: "workflows", label: "工作流与优化", desc: "绑定工作流并运行体检优化闭环", icon: GitBranch },
  { id: "channels", label: "IM 通道", desc: "通过通道插件为本助手接入一个外部 IM 账号", icon: MessageSquare },
  { id: "security", label: "安全与审计", desc: "自主权策略、行动项、审计日志与配置源码", icon: ShieldCheck },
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

const EFFORT_LABELS: Record<string, string> = {
  minimal: "极简（minimal）",
  low: "轻量（low）",
  medium: "均衡（medium）",
  high: "深入（high）",
  xhigh: "极致（xhigh）",
};

interface Props {
  open: boolean;
  onClose: () => void;
  initialTab?: ConfigTabId;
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
}

/**
 * Antigravity 风格 Bot 宽幅配置大弹窗：
 * - 左侧纵向导航分 7 个清晰标签页，右侧宽敞工作区；
 * - 支持 Grok Bot 风格内置几何 SVG 头像与本地图片上传；
 * - IM 通道完全由已发现的 `zeroflow:channel` 插件动态驱动，不与飞书硬绑定。
 */
export function AssistantConfigModal({
  open,
  onClose,
  initialTab = "general",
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
}: Props) {
  // 所有 Hooks 置顶
  const [activeTab, setActiveTab] = useState<ConfigTabId>(initialTab);
  const [saving, setSaving] = useState(false);

  // 常规与头像
  const [nameDraft, setNameDraft] = useState("");
  const [descDraft, setDescDraft] = useState("");
  const [tagsDraft, setTagsDraft] = useState("");
  const [avatarUrlDraft, setAvatarUrlDraft] = useState("");
  const fileInputRef = useRef<HTMLInputElement | null>(null);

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

  // 插件化 IM 通道表单（支持新增或编辑当前助手名下任意通道实例）
  const [editingChAccountId, setEditingChAccountId] = useState<string | null>(null);
  const [chKind, setChKind] = useState("feishu");
  const [chRegion, setChRegion] = useState("");
  const [chAppId, setChAppId] = useState("");
  const [chAppSecret, setChAppSecret] = useState("");
  const [chDmPolicy, setChDmPolicy] = useState<DmPolicy>("pairing");
  const [chGroupPolicy, setChGroupPolicy] = useState<GroupAccessPolicy>("allowlist");
  const [chBusy, setChBusy] = useState(false);
  const [bindExistingAccId, setBindExistingAccId] = useState("");

  // 行动项
  const [newActionTitle, setNewActionTitle] = useState("");

  useEffect(() => {
    if (open) setActiveTab(initialTab);
  }, [open, initialTab]);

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
    setAvatarUrlDraft(isImageAvatar(detail.config.avatar) ? detail.config.avatar ?? "" : "");
  }, [detail?.config.id, detail?.config.name, detail?.config.description, detail?.config.avatar]);

  useEffect(() => {
    if (!open || !detail || activeTab !== "memory") return;
    let alive = true;
    api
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
  }, [open, activeTab, detail?.config.id, selectedMemFile]);

  // 初始化 IM 插件选择默认项
  useEffect(() => {
    if (channelPlugins.length === 0) return;
    if (!channelPlugins.some((p) => p.kind === chKind)) {
      setChKind(channelPlugins[0].kind);
      setChRegion(channelPlugins[0].regions[0]?.value ?? "default");
    } else if (!chRegion) {
      const cur = channelPlugins.find((p) => p.kind === chKind);
      setChRegion(cur?.regions[0]?.value ?? "default");
    }
  }, [channelPlugins, chKind, chRegion]);

  const activePlugin = useMemo(
    () => channelPlugins.find((p) => p.kind === chKind) ?? channelPlugins[0] ?? null,
    [channelPlugins, chKind]
  );

  const pluginOptions = useMemo(() => {
    if (channelPlugins.length > 0) {
      return channelPlugins.map((p) => ({
        value: p.kind,
        label: p.loaded ? p.display_name : `${p.display_name}（未加载）`,
      }));
    }
    return [{ value: "feishu", label: "飞书 / Lark（待加载插件）" }];
  }, [channelPlugins]);

  const regionOptions = useMemo(() => {
    if (activePlugin && activePlugin.regions.length > 0) {
      return activePlugin.regions;
    }
    return [{ value: "default", label: "默认区域" }];
  }, [activePlugin]);

  const runtimeOptions = useMemo(
    () => [
      { value: "", label: "自动选择已启用运行时" },
      ...runtimeConfigs.map((r) => ({
        value: r.runtime_id,
        label: resolveRuntimeDisplayName(runtimeConfigs, r.runtime_id),
      })),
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
      { value: "", label: "跟随运行时默认模型" },
      ...models.map((m) => ({
        value: m.id,
        label: resolveModelDisplayInfo(runtimeConfigs, activeRt?.runtime_id, m.id).label,
      })),
    ];
  }, [activeRt, runtimeConfigs]);

  const effortOptions = useMemo(() => {
    const models = activeRt?.scan?.models ?? [];
    const curModelId = detail?.config.execution.model || activeRt?.default_model || "";
    const matched = models.find((m) => m.id === curModelId) ?? models[0] ?? null;
    const supported = matched?.supported_reasoning_efforts ?? [];
    const list = supported.length > 0 ? supported : ["low", "medium", "high"];
    return [
      { value: "", label: "跟随默认推理强度" },
      ...list.map((eff) => ({ value: eff, label: EFFORT_LABELS[eff] ?? eff })),
    ];
  }, [activeRt, detail?.config.execution.model]);

  const unlinkedAccounts = useMemo(() => {
    if (!detail) return [];
    const boundIds = new Set(detail.config.channel_bindings.map((cb) => cb.account_id));
    return channelAccounts.filter((a) => !boundIds.has(a.id));
  }, [detail, channelAccounts]);

  if (!open || !detail) return null;

  const currentNav = NAV_ITEMS.find((n) => n.id === activeTab) ?? NAV_ITEMS[0];

  const persistConfig = async (next: BotConfig, okMsg: string) => {
    setSaving(true);
    try {
      const updated = await api.updateBotConfig(next);
      onDetailChange(updated);
      await onRefreshList();
      toast.ok(okMsg);
    } catch (e) {
      toast.err(`保存配置失败：${String(e)}`);
    } finally {
      setSaving(false);
    }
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

  const handleUploadAvatarFile = async (file: File | undefined) => {
    if (!file) return;
    try {
      const dataUrl = await compressImageFileToDataUrl(file);
      await persistConfig({ ...detail.config, avatar: dataUrl }, "已更新自定义头像");
    } catch (e) {
      toast.err(`上传头像失败：${String(e)}`);
    }
  };

  const handleStartEditChannel = (accountId: string) => {
    const binding = detail.config.channel_bindings.find((c) => c.account_id === accountId);
    const acc = channelAccounts.find((a) => a.id === accountId);
    if (!acc) return;
    setEditingChAccountId(acc.id);
    setChKind(acc.kind);
    setChRegion(acc.region);
    setChAppId(acc.app_id);
    setChAppSecret("");
    setChDmPolicy(binding?.dm_policy ?? "pairing");
    setChGroupPolicy(binding?.group_policy ?? "allowlist");
  };

  const resetChannelForm = () => {
    setEditingChAccountId(null);
    setChAppId("");
    setChAppSecret("");
    setChDmPolicy("pairing");
    setChGroupPolicy("allowlist");
  };

  const handleSaveChannelBinding = async () => {
    const appId = chAppId.trim();
    const secret = chAppSecret.trim();
    if (!appId) {
      toast.err(`请填写 ${activePlugin?.app_id_label ?? "App ID"}`);
      return;
    }
    if (!editingChAccountId && !secret) {
      toast.err(`请填写 ${activePlugin?.secret_label ?? "通道密钥"}（ZeroFlow 自动加密托管）`);
      return;
    }
    const accountId = editingChAccountId ?? `bot-${detail.config.id}-${chKind}`;
    const displayLabel = activePlugin?.display_name ?? chKind;
    setChBusy(true);
    try {
      await api.upsertChannelAccount({
        id: accountId,
        kind: chKind,
        display_name:
          channelAccounts.find((a) => a.id === accountId)?.display_name ||
          `${detail.config.name} · ${displayLabel}`,
        region: chRegion || regionOptions[0]?.value || "default",
        transport: "websocket",
        app_id: appId,
        app_secret: secret || null,
        secret_ref: "",
        enabled: true,
      });
      const updated = await api.bindBotChannel(
        detail.config.id,
        accountId,
        chDmPolicy,
        chGroupPolicy,
        detail.config.channel_bindings.length === 0
      );
      onDetailChange(updated);
      resetChannelForm();
      try {
        await api.connectChannelAccount(accountId);
        toast.ok("已保存并自动连接 IM 通道");
      } catch (connectErr) {
        toast.err(
          `已保存通道，但自动连接失败：${String(connectErr)}（请检查凭据或在飞书后台开启长连接）`
        );
      }
      await onRefreshList();
    } catch (e) {
      toast.err(`保存 IM 通道失败：${String(e)}`);
    } finally {
      setChBusy(false);
    }
  };

  const resolvePluginLabel = (kind: string) =>
    channelPlugins.find((p) => p.kind === kind)?.display_name ?? kind;

  const handleSaveMemory = async () => {
    setMemSaving(true);
    try {
      await api.writeBotMemoryFile(detail.config.id, selectedMemFile, memContent);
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
      const updated = await api.bindBotWorkflow(detail.config.id, {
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
      const rep = await api.optimizeWorkflowWithBot({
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
      await api.addActionItem({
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
              <span className="zf-bot-modal-nav-id">{detail.config.id}</span>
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
                  <span>{item.label}</span>
                </button>
              );
            })}
          </div>
        </nav>

        {/* 右侧宽敞配置内容区 */}
        <section className="zf-bot-modal-main">
          <header className="zf-bot-modal-head">
            <div className="zf-bot-modal-title-group">
              <span className="zf-bot-modal-title">{currentNav.label}</span>
              <span className="zf-bot-modal-sub">{currentNav.desc}</span>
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
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>助手头像</span>
                    <div style={{ display: "inline-flex", gap: 6 }}>
                      <input
                        ref={fileInputRef}
                        type="file"
                        accept="image/*"
                        hidden
                        onChange={(e) => {
                          const file = e.target.files?.[0];
                          void handleUploadAvatarFile(file);
                          e.target.value = "";
                        }}
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={saving}
                        onClick={() => fileInputRef.current?.click()}
                      >
                        <Upload size={13} strokeWidth={1.5} /> 上传图片
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        disabled={saving}
                        onClick={() =>
                          void persistConfig({ ...detail.config, avatar: null }, "已恢复默认头像")
                        }
                      >
                        恢复默认
                      </Button>
                    </div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 16 }}>
                    <BotAvatar
                      botId={detail.config.id}
                      avatar={detail.config.avatar}
                      size={56}
                      title={detail.config.name}
                    />
                    <div style={{ flex: 1, minWidth: 0 }}>
                      <Field label="自定义图片 URL（可选）" hint="支持 https:// 图片链接或直接上传本地图片">
                        <div style={{ display: "flex", gap: 8 }}>
                          <Input
                            value={avatarUrlDraft}
                            onChange={(e) => setAvatarUrlDraft(e.target.value)}
                            placeholder="https://example.com/avatar.png"
                          />
                          <Button
                            variant="secondary"
                            size="sm"
                            disabled={saving || !avatarUrlDraft.trim()}
                            onClick={() =>
                              void persistConfig(
                                { ...detail.config, avatar: avatarUrlDraft.trim() },
                                "已应用自定义头像"
                              )
                            }
                          >
                            应用
                          </Button>
                        </div>
                      </Field>
                    </div>
                  </div>
                  <div className="zf-bot-avatar-grid">
                    {BOT_AVATAR_PRESETS.map((preset) => {
                      const val = `preset:${preset.id}`;
                      const selected = detail.config.avatar === val;
                      return (
                        <button
                          key={preset.id}
                          type="button"
                          className={`zf-bot-avatar-option ${selected ? "is-selected" : ""}`.trim()}
                          onClick={() =>
                            void persistConfig(
                              { ...detail.config, avatar: val },
                              `已切换为「${preset.label}」头像`
                            )
                          }
                        >
                          <BotAvatar botId={detail.config.id} avatar={val} size={36} />
                          <span className="zf-bot-avatar-option-label">{preset.label}</span>
                        </button>
                      );
                    })}
                  </div>
                </div>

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
                      placeholder="一句话描述该助手的定位与职责"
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
                          void api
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
                  <Field label="推理强度">
                    <Select
                      value={detail.config.execution.reasoning_effort ?? ""}
                      disabled={saving}
                      onValueChange={(v) => {
                        void persistConfig(
                          {
                            ...detail.config,
                            execution: { ...detail.config.execution, reasoning_effort: v || null },
                          },
                          "已更新推理强度"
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
                        { value: "bot_home", label: "助手专属目录（bot_home）" },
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
                        void api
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
                        void api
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
                          void api.unbindBotWorkflow(detail.config.id, wb.id).then(onDetailChange);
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
                        { value: "trigger", label: "trigger（触发执行）" },
                        { value: "supervisor", label: "supervisor（监护与推送审批）" },
                        { value: "optimizer", label: "optimizer（定期优化）" },
                      ]}
                    />
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <Input
                      value={bindNotifyTarget}
                      onChange={(e) => setBindNotifyTarget(e.target.value)}
                      placeholder="通知目标（可选，如通道账号 ID）"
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
                      <Sparkles size={13} strokeWidth={1.5} /> {optBusy ? "体检中…" : "运行优化体检"}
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
              const showForm = !activeBinding || editingChAccountId !== null;
              return (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>已绑定 IM 通道（{activeBinding ? "1 / 1" : "0 / 1"}）</span>
                  </div>
                  {!activeBinding ? (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      每个助手最多接入一个外部 IM 通道，请在下方选择已加载的通道插件完成绑定。
                    </div>
                  ) : (
                    (() => {
                      const cb = activeBinding;
                      const acc = channelAccounts.find((a) => a.id === cb.account_id);
                      return (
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
                            <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                              {cb.account_id} · 私聊 {cb.dm_policy} · 群聊 {cb.group_policy}
                            </span>
                          </div>
                          <div style={{ display: "inline-flex", gap: 4, flexShrink: 0 }}>
                            {acc && (
                              <>
                                <Button
                                  variant="ghost"
                                  size="icon"
                                  title="编辑此通道"
                                  aria-label="编辑此通道"
                                  onClick={() => handleStartEditChannel(acc.id)}
                                >
                                  <Pencil size={13} strokeWidth={1.5} />
                                </Button>
                                <Button
                                  variant="secondary"
                                  size="sm"
                                  disabled={chBusy}
                                  onClick={() => {
                                    setChBusy(true);
                                    const task =
                                      acc.status === "connected"
                                        ? api.disconnectChannelAccount(acc.id)
                                        : api.connectChannelAccount(acc.id);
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
                              </>
                            )}
                            <Button
                              variant="ghost"
                              size="icon"
                              title="解绑此通道"
                              aria-label="解绑此通道"
                              onClick={() => {
                                resetChannelForm();
                                void api
                                  .unbindBotChannel(detail.config.id, cb.account_id)
                                  .then(onDetailChange)
                                  .then(onRefreshList);
                              }}
                            >
                              <Trash2 size={13} strokeWidth={1.5} />
                            </Button>
                          </div>
                        </div>
                      );
                    })()
                  )}
                </div>

                {/* 单 IM 规则：仅未绑定或编辑当前绑定时展示插件化配置表单 */}
                {showForm && (
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>
                      {editingChAccountId
                        ? `编辑通道：${editingChAccountId}`
                        : "新增 IM 通道接入（插件驱动）"}
                    </span>
                    {editingChAccountId && (
                      <Button variant="ghost" size="sm" onClick={resetChannelForm}>
                        取消编辑
                      </Button>
                    )}
                  </div>
                  <div className="zf-asst-field-grid-2">
                    <Field label="IM 通道插件">
                      <Select
                        value={chKind}
                        disabled={editingChAccountId !== null}
                        onValueChange={(nextKind) => {
                          setChKind(nextKind);
                          const plug = channelPlugins.find((p) => p.kind === nextKind);
                          setChRegion(plug?.regions[0]?.value ?? "default");
                        }}
                        options={pluginOptions}
                      />
                    </Field>
                    {regionOptions.length > 1 && (
                      <Field label="服务区域">
                        <Select value={chRegion} onValueChange={setChRegion} options={regionOptions} />
                      </Field>
                    )}
                  </div>
                  <div className="zf-asst-field-grid-2">
                    <Field label={activePlugin?.app_id_label ?? "App ID / Bot ID"}>
                      <Input
                        value={chAppId}
                        onChange={(e) => setChAppId(e.target.value)}
                        placeholder={activePlugin?.app_id_placeholder ?? "输入应用或机器人 ID"}
                      />
                    </Field>
                    <Field
                      label={activePlugin?.secret_label ?? "App Secret / Token"}
                      hint={editingChAccountId ? "留空保持已加密密钥不变" : "AES-256-GCM 加密托管"}
                    >
                      <Input
                        type="password"
                        value={chAppSecret}
                        onChange={(e) => setChAppSecret(e.target.value)}
                        placeholder={
                          editingChAccountId
                            ? "已加密保存（留空保持不变）"
                            : activePlugin?.secret_placeholder ?? "粘贴通道密钥"
                        }
                      />
                    </Field>
                  </div>
                  <div className="zf-asst-field-grid-2">
                    <Field label="私聊策略">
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
                    <Field label="群聊策略">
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
                      disabled={chBusy}
                      onClick={() => void handleSaveChannelBinding()}
                    >
                      <ShieldCheck size={13} strokeWidth={1.5} />{" "}
                      {chBusy ? "保存中…" : editingChAccountId ? "更新绑定" : "保存并绑定"}
                    </Button>
                  </div>
                </div>
                )}

                {!activeBinding && unlinkedAccounts.length > 0 && (
                  <div className="zf-bot-modal-card">
                    <div className="zf-asst-section-title">
                      <span>或绑定已有全局通道账号</span>
                    </div>
                    <div style={{ display: "flex", gap: 8 }}>
                      <Select
                        value={bindExistingAccId}
                        onValueChange={setBindExistingAccId}
                        options={[
                          { value: "", label: "选择全局账号" },
                          ...unlinkedAccounts.map((a) => ({
                            value: a.id,
                            label: `${a.display_name}（${resolvePluginLabel(a.kind)}）`,
                          })),
                        ]}
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={!bindExistingAccId}
                        onClick={() => {
                          void api
                            .bindBotChannel(detail.config.id, bindExistingAccId, "pairing", "allowlist", true)
                            .then(onDetailChange)
                            .then(onRefreshList)
                            .then(() => {
                              setBindExistingAccId("");
                              toast.ok("已绑定已有通道账号");
                            });
                        }}
                      >
                        绑定
                      </Button>
                    </div>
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
                            void api.doneActionItem(a.id).then(onRefreshActions);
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

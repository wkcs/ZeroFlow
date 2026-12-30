import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Activity,
  Bot,
  Check,
  Copy,
  HeartPulse,
  Link2,
  Plus,
  Power,
  Send,
  Trash2,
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
  BotDetailView,
  BotSummaryRecord,
  BotWorkflowBindingMode,
  ChannelAccountRecord,
  DaemonStatusDto,
  RuntimeView,
} from "../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";

interface Props {
  runtimeConfigs: RuntimeView[];
}

type InspectorTab = "mode" | "actions" | "bindings" | "memory";

interface LocalChatMsg {
  id: string;
  role: "user" | "assistant" | "system";
  content: string;
  meta?: string;
}

/**
 * ZeroFlow v8.0「助手（Assistants）」一级全贴边无缝工作台视图：
 * - 零写死角色枚举：用户可自由创建、克隆、启停、删除任意数量 Bot；
 * - 右栏可折叠上下文面板覆盖：工作模式 / 行动项 / 工作流与飞书通道绑定 / 透明文件记忆。
 */
export function AssistantsView({ runtimeConfigs }: Props) {
  const [daemon, setDaemon] = useState<DaemonStatusDto | null>(null);
  const [bots, setBots] = useState<BotSummaryRecord[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [detail, setDetail] = useState<BotDetailView | null>(null);
  const [actions, setActions] = useState<ActionItemRecord[]>([]);
  const [channelAccounts, setChannelAccounts] = useState<ChannelAccountRecord[]>([]);

  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("mode");
  const [tagFilter, setTagFilter] = useState("");
  const [messagesByBot, setMessagesByBot] = useState<Record<string, LocalChatMsg[]>>({});
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);

  // 记忆编辑状态
  const [selectedMemFile, setSelectedMemFile] = useState("SOUL.md");
  const [memContent, setMemContent] = useState("");
  const [memSaving, setMemSaving] = useState(false);

  // 新建助手弹窗
  const [createOpen, setCreateOpen] = useState(false);
  const [newId, setNewId] = useState("");
  const [newName, setNewName] = useState("");
  const [newDesc, setNewDesc] = useState("");
  const [newTags, setNewTags] = useState("");
  const [newRuntime, setNewRuntime] = useState("");

  // 快捷新增行动项 / 工作流绑定 / 通道绑定
  const [newActionTitle, setNewActionTitle] = useState("");
  const [bindWfId, setBindWfId] = useState("*");
  const [bindWfMode, setBindWfMode] = useState<BotWorkflowBindingMode>("supervisor");
  const [bindNotifyTarget, setBindNotifyTarget] = useState("");
  const [bindChAccount, setBindChAccount] = useState("");

  const loadList = useCallback(async () => {
    try {
      const [ds, list, accs] = await Promise.all([
        api.daemonStatus(),
        api.listBots(),
        api.listChannelAccounts(),
      ]);
      setDaemon(ds);
      setBots(list);
      setChannelAccounts(accs);
      setSelectedId((prev) => {
        if (prev && list.some((b) => b.id === prev)) return prev;
        return list[0]?.id ?? null;
      });
    } catch (e) {
      toast.err(`加载助手列表失败：${String(e)}`);
    }
  }, []);

  const loadDetail = useCallback(async (botId: string) => {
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
    if (selectedId) {
      void loadDetail(selectedId);
    } else {
      setDetail(null);
    }
  }, [selectedId, loadDetail]);

  useEffect(() => {
    if (selectedId && inspectorTab === "memory") {
      void loadMemory(selectedId, selectedMemFile);
    }
  }, [selectedId, selectedMemFile, inspectorTab, loadMemory]);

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

  const runtimeOptions = useMemo(() => {
    return [
      { value: "", label: "自动选择已启用运行时" },
      ...runtimeConfigs.map((r) => ({
        value: r.runtime_id,
        label: r.display_name || r.runtime_id,
      })),
    ];
  }, [runtimeConfigs]);

  const currentMessages = selectedId ? messagesByBot[selectedId] ?? [] : [];

  const handleCreate = async () => {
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
      setSelectedId(created.config.id);
    } catch (e) {
      toast.err(`创建失败：${String(e)}`);
    }
  };

  const handleSend = async () => {
    if (!selectedId || !draft.trim() || sending) return;
    const text = draft.trim();
    setDraft("");
    setSending(true);
    const userMsg: LocalChatMsg = {
      id: `u-${Date.now()}`,
      role: "user",
      content: text,
    };
    setMessagesByBot((prev) => ({
      ...prev,
      [selectedId]: [...(prev[selectedId] ?? []), userMsg],
    }));
    try {
      const resp = await api.chatWithBot({
        bot_id: selectedId,
        message: text,
        session_scope: `desktop:${selectedId}`,
        profile: "interactive",
      });
      const rtName = resolveRuntimeDisplayName(runtimeConfigs, resp.runtime_id);
      const modelInfo = resolveModelDisplayInfo(runtimeConfigs, resp.runtime_id, resp.model);
      setMessagesByBot((prev) => ({
        ...prev,
        [selectedId]: [
          ...(prev[selectedId] ?? []),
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
        [selectedId]: [
          ...(prev[selectedId] ?? []),
          {
            id: `e-${Date.now()}`,
            role: "system",
            content: `调用失败：${String(e)}`,
          },
        ],
      }));
    } finally {
      setSending(false);
    }
  };

  const handleHeartbeat = async () => {
    if (!selectedId || sending) return;
    setSending(true);
    try {
      const res = await api.runBotHeartbeat(selectedId);
      setMessagesByBot((prev) => ({
        ...prev,
        [selectedId]: [
          ...(prev[selectedId] ?? []),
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
    const targetId = `${detail.config.id}-copy`;
    try {
      const cloned = await api.cloneBot(detail.config.id, targetId);
      toast.ok(`已克隆为「${cloned.config.name}」`);
      await loadList();
      setSelectedId(cloned.config.id);
    } catch (e) {
      toast.err(`克隆失败：${String(e)}`);
    }
  };

  const handleDelete = async () => {
    if (!detail) return;
    try {
      await api.deleteBot(detail.config.id, false);
      toast.ok(`已归档助手「${detail.config.name}」`);
      setSelectedId(null);
      await loadList();
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
    }
  };

  const handleSaveMemory = async () => {
    if (!selectedId) return;
    setMemSaving(true);
    try {
      await api.writeBotMemoryFile(selectedId, selectedMemFile, memContent);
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
        creator_bot_id: selectedId,
      });
      setNewActionTitle("");
      if (selectedId) await loadDetail(selectedId);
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
              助手
            </span>
            <Badge variant={daemon?.running ? "ok" : "neutral"}>
              <Activity size={11} strokeWidth={1.5} />{" "}
              {daemon?.running ? `Daemon 在线 (${daemon.connected_clients})` : "本地直连模式"}
            </Badge>
          </div>
          <Button variant="primary" size="sm" onClick={() => setCreateOpen(true)}>
            <Plus size={13} strokeWidth={1.5} /> 新建助手
          </Button>
        </div>
      </TitlebarPortal>

      {/* 左栏：用户自由创建的 Bot 名录 */}
      <aside
        style={{
          width: 248,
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
            placeholder="筛选助手或标签…"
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
            gap: 4,
          }}
        >
          {filteredBots.length === 0 ? (
            <div
              style={{
                padding: "20px 8px",
                textAlign: "center",
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
              }}
            >
              暂无助手，点击右上角自由创建
            </div>
          ) : (
            filteredBots.map((b) => {
              const active = b.id === selectedId;
              const rtLabel = b.runtime_id
                ? resolveRuntimeDisplayName(runtimeConfigs, b.runtime_id)
                : "";
              return (
                <button
                  key={b.id}
                  type="button"
                  onClick={() => setSelectedId(b.id)}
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
      </aside>

      {/* 中栏：对话主舞台 */}
      <main
        style={{
          flex: 1,
          minWidth: 0,
          display: "flex",
          flexDirection: "column",
          borderRight: "1px solid var(--zf-border-subtle)",
        }}
      >
        {!detail ? (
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
                    void handleSend();
                  }
                }}
              />
              <Button
                variant="primary"
                size="sm"
                disabled={sending || !draft.trim()}
                onClick={() => void handleSend()}
              >
                <Send size={13} strokeWidth={1.5} /> {sending ? "发送中…" : "发送"}
              </Button>
            </div>
          </>
        )}
      </main>

      {/* 右栏：可组合属性与上下文面板 */}
      <aside
        style={{
          width: 340,
          flexShrink: 0,
          background: "var(--zf-bg-surface)",
          display: "flex",
          flexDirection: "column",
          minHeight: 0,
        }}
      >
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
                        heartbeat_interval_secs: detail.config.work_mode.heartbeat.interval_secs || 900,
                      })
                      .then(setDetail);
                  }}
                >
                  {detail.config.work_mode.heartbeat.enabled ? "已开启" : "已关闭"}
                </Button>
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
                            if (selectedId) void loadDetail(selectedId);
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
                      <div style={{ color: "var(--zf-text-muted)", fontSize: "var(--zf-text-2xs)" }}>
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
      </aside>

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
            <Button variant="primary" size="sm" onClick={() => void handleCreate()}>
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
    </div>
  );
}

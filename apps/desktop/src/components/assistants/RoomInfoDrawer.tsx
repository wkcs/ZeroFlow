import { useEffect, useMemo, useRef, useState } from "react";
import {
  Archive,
  ArrowRightLeft,
  BookOpen,
  Check,
  ListTodo,
  Pencil,
  SlidersHorizontal,
  UserPlus,
  Users,
  X,
} from "lucide-react";
import { api } from "../../api";
import { useHostStore } from "../../stores/hostStore";
import { resolveHostDisplayName } from "../remote/HostSourceBadge";
import type { BotSummaryRecord, RoomDetailView } from "../../types";
import { Badge, Button, Field, Input, Select, Textarea, toast } from "../ui";
import { BotAvatar, HumanSelfAvatar } from "./BotAvatar";
import { BotAvatarEditor } from "./BotAvatarEditor";
import { RoomAvatar } from "./roomAvatar";
import { buildDirectoryFromRoomDetail } from "./roomMentions";

type RoomSettingsTab = "members" | "blackboard" | "actions" | "advanced";

const NAV_ITEMS: Array<{
  id: RoomSettingsTab;
  label: string;
  desc: string;
  icon: typeof Users;
}> = [
  {
    id: "members",
    label: "群成员",
    desc: "查看群内成员构成并邀请助手加入协作",
    icon: Users,
  },
  {
    id: "blackboard",
    label: "共享黑板",
    desc: "维护群协作目标、关联工作流与共识笔记",
    icon: BookOpen,
  },
  {
    id: "actions",
    label: "群行动项",
    desc: "跟踪并核销当前协作群聊的待办行动项",
    icon: ListTodo,
  },
  {
    id: "advanced",
    label: "委托与管理",
    desc: "防循环跳数上限、助手间显式委托与群归档",
    icon: SlidersHorizontal,
  },
];

interface Props {
  open: boolean;
  onClose: () => void;
  roomDetail: RoomDetailView | null;
  bots: BotSummaryRecord[];
  onRoomUpdated: (next: RoomDetailView) => void;
  onRefreshList: () => Promise<void>;
  onRoomArchived: () => Promise<void>;
}

/**
 * 与 Bot 设置弹窗（`AssistantConfigModal`）风格一致的居中宽幅群聊设置浮窗：
 * - 左侧纵向导航分栏：群成员 / 共享黑板 / 群行动项 / 委托与管理；
 * - 右侧宽敞卡片工作区；支持遮罩点击与 Esc 关闭。
 */
export function RoomInfoDrawer({
  open,
  onClose,
  roomDetail,
  bots,
  onRoomUpdated,
  onRefreshList,
  onRoomArchived,
}: Props) {
  // 全部 Hooks 置顶，严禁在提前 return 之后调用 Hook
  const [activeTab, setActiveTab] = useState<RoomSettingsTab>("members");
  const [editingBb, setEditingBb] = useState(false);
  const [bbGoal, setBbGoal] = useState("");
  const [bbFlows, setBbFlows] = useState("");
  const [bbNotes, setBbNotes] = useState("");
  const [bbSaving, setBbSaving] = useState(false);

  const [inviteBotId, setInviteBotId] = useState("");
  const [delegateFrom, setDelegateFrom] = useState("");
  const [delegateTo, setDelegateTo] = useState("");
  const [delegateBrief, setDelegateBrief] = useState("");
  const [delegating, setDelegating] = useState(false);
  const avatarSaveSeq = useRef(0);
  const confirmedRoomRef = useRef(roomDetail);
  const { hosts: savedHosts } = useHostStore();

  useEffect(() => {
    if (avatarSaveSeq.current === 0) confirmedRoomRef.current = roomDetail;
  }, [roomDetail]);

  useEffect(() => {
    setEditingBb(false);
  }, [roomDetail?.room.id]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  const memberDirectory = useMemo(
    () => (roomDetail ? buildDirectoryFromRoomDetail(roomDetail, bots) : []),
    [roomDetail, bots]
  );

  const botNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const b of bots) map.set(b.id, b.name);
    return map;
  }, [bots]);

  const roomBotOptions = useMemo(() => {
    if (!roomDetail) return [];
    return roomDetail.members
      .filter((m) => m.member_kind === "bot")
      .map((m) => ({
        value: m.member_id,
        label: botNameMap.get(m.member_id) ?? m.member_id,
      }));
  }, [roomDetail, botNameMap]);

  const invitableOptions = useMemo(() => {
    if (!roomDetail) return [];
    const joined = new Set(
      roomDetail.members.filter((m) => m.member_kind === "bot").map((m) => m.member_id)
    );
    return [
      { value: "", label: "选择要邀请的助手" },
      ...bots
        .filter((b) => !joined.has(b.id))
        .map((b) => {
          const sep = b.id.indexOf("::");
          const label =
            sep > 0
              ? `${b.name} · ${resolveHostDisplayName(b.id.slice(0, sep), savedHosts)}`
              : b.name;
          return { value: b.id, label };
        }),
    ];
  }, [roomDetail, bots, savedHosts]);

  useEffect(() => {
    if (roomBotOptions.length >= 1 && !delegateFrom) {
      setDelegateFrom(roomBotOptions[0].value);
    }
    if (roomBotOptions.length >= 2 && !delegateTo) {
      setDelegateTo(roomBotOptions[1].value);
    }
  }, [roomBotOptions, delegateFrom, delegateTo]);

  if (!open || !roomDetail) return null;

  const currentNav = NAV_ITEMS.find((item) => item.id === activeTab) ?? NAV_ITEMS[0];

  const persistAvatar = (avatar: string | null) => {
    const seq = ++avatarSaveSeq.current;
    onRoomUpdated({ ...roomDetail, room: { ...roomDetail.room, avatar } });
    void api
      .setRoomAvatar(roomDetail.room.id, avatar)
      .then((updated) => {
        if (seq !== avatarSaveSeq.current) return;
        avatarSaveSeq.current = 0;
        confirmedRoomRef.current = updated;
        onRoomUpdated(updated);
        void onRefreshList();
      })
      .catch((e) => {
        if (seq !== avatarSaveSeq.current) return;
        avatarSaveSeq.current = 0;
        if (confirmedRoomRef.current) onRoomUpdated(confirmedRoomRef.current);
        toast.err(`保存群聊头像失败：${String(e)}`);
      });
  };

  const startEditBb = () => {
    setBbGoal(roomDetail.room.blackboard.goal ?? "");
    setBbFlows(roomDetail.room.blackboard.linked_flow_ids.join(", "));
    setBbNotes(roomDetail.room.blackboard.notes.join("\n"));
    setEditingBb(true);
  };

  const saveBb = async () => {
    setBbSaving(true);
    try {
      const updated = await api.updateRoomBlackboard(roomDetail.room.id, {
        ...roomDetail.room.blackboard,
        goal: bbGoal.trim(),
        linked_flow_ids: bbFlows
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
        notes: bbNotes
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean),
      });
      onRoomUpdated(updated);
      setEditingBb(false);
      await onRefreshList();
      toast.ok("已更新群共享黑板");
    } catch (e) {
      toast.err(`保存黑板失败：${String(e)}`);
    } finally {
      setBbSaving(false);
    }
  };

  const handleInvite = async () => {
    if (!inviteBotId) return;
    try {
      const displayName = botNameMap.get(inviteBotId);
      const namesMap = displayName ? { [inviteBotId]: displayName } : undefined;
      const updated = await api.inviteRoomMembers(roomDetail.room.id, [inviteBotId], [], namesMap);
      onRoomUpdated(updated);
      setInviteBotId("");
      toast.ok("已邀请助手入群");
    } catch (e) {
      toast.err(`邀请失败：${String(e)}`);
    }
  };

  const handleDelegate = async () => {
    if (!delegateFrom || !delegateTo || !delegateBrief.trim()) return;
    setDelegating(true);
    try {
      await api.delegateRoomBot(
        roomDetail.room.id,
        delegateFrom,
        delegateTo,
        delegateBrief.trim(),
        0
      );
      setDelegateBrief("");
      const refreshed = await api.showRoom(roomDetail.room.id);
      onRoomUpdated(refreshed);
      toast.ok("已完成助手间委托");
    } catch (e) {
      toast.err(`委托失败：${String(e)}`);
    } finally {
      setDelegating(false);
    }
  };

  const handleArchive = async () => {
    try {
      await api.archiveRoom(roomDetail.room.id, false);
      toast.ok("已归档群聊");
      onClose();
      await onRoomArchived();
    } catch (e) {
      toast.err(`归档失败：${String(e)}`);
    }
  };

  return (
    <div className="zf-bot-modal-backdrop" onClick={onClose}>
      <div
        className="zf-bot-modal"
        role="dialog"
        aria-modal="true"
        aria-label={`${roomDetail.room.name} 群聊设置`}
        onClick={(e) => e.stopPropagation()}
      >
        {/* 左侧纵向标签导航（对齐 AssistantConfigModal） */}
        <nav className="zf-bot-modal-nav" aria-label="群聊设置分区">
          <div className="zf-bot-modal-nav-head">
            <RoomAvatar
              roomId={roomDetail.room.id}
              avatar={roomDetail.room.avatar}
              size={34}
              title={roomDetail.room.name}
            />
            <div className="zf-bot-modal-nav-titles">
              <span className="zf-bot-modal-nav-name">{roomDetail.room.name}</span>
              <span className="zf-bot-modal-nav-id">{roomDetail.room.id}</span>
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
              title="关闭群聊设置"
              aria-label="关闭群聊设置"
              onClick={onClose}
            >
              <X size={16} strokeWidth={1.5} />
            </Button>
          </header>

          <div className="zf-bot-modal-body">
            {activeTab === "members" && (
              <>
                <BotAvatarEditor
                  subject="room"
                  botId={roomDetail.room.id}
                  title={roomDetail.room.name}
                  avatar={roomDetail.room.avatar}
                  onChange={persistAvatar}
                />
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span className="zf-tabular">当前成员（{memberDirectory.length}）</span>
                  </div>
                  <div className="zf-room-member-grid">
                    {memberDirectory.map((member) => {
                      const tooltip =
                        member.displayName !== member.id
                          ? `${member.displayName} (${member.id})`
                          : member.displayName;
                      return (
                        <div key={`${member.kind}:${member.id}`} className="zf-room-member-tile">
                          {member.kind === "bot" ? (
                            <BotAvatar
                              botId={member.id}
                              avatar={member.avatar}
                              size={36}
                              title={tooltip}
                            />
                          ) : member.isSelf ? (
                            <HumanSelfAvatar size={36} title={tooltip} />
                          ) : (
                            <div className="zf-asst-avatar is-lg" title={tooltip}>
                              {member.displayName.slice(0, 1)}
                            </div>
                          )}
                          <span className="zf-room-member-name" title={tooltip}>
                            {member.displayName}
                          </span>
                          {member.hostId ? (
                            <Badge variant="info" title={`远端主机：${member.hostId}`}>
                              {resolveHostDisplayName(member.hostId, savedHosts)}
                            </Badge>
                          ) : (
                            <span className="zf-room-member-role">{member.roleLabel}</span>
                          )}
                        </div>
                      );
                    })}
                  </div>
                </div>

                {invitableOptions.length > 1 && (
                  <div className="zf-bot-modal-card">
                    <div className="zf-asst-section-title">
                      <span>邀请助手加入群聊</span>
                    </div>
                    <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                      <div style={{ flex: 1, minWidth: 0 }}>
                        <Select
                          value={inviteBotId}
                          onValueChange={setInviteBotId}
                          options={invitableOptions}
                        />
                      </div>
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={!inviteBotId}
                        onClick={() => void handleInvite()}
                      >
                        <UserPlus size={13} strokeWidth={1.5} /> 邀请
                      </Button>
                    </div>
                  </div>
                )}
              </>
            )}

            {activeTab === "blackboard" && (
              <div className="zf-bot-modal-card">
                <div className="zf-asst-section-title">
                  <span>群共享黑板</span>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => (editingBb ? setEditingBb(false) : startEditBb())}
                  >
                    <Pencil size={12} strokeWidth={1.5} /> {editingBb ? "取消" : "编辑"}
                  </Button>
                </div>
                {editingBb ? (
                  <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                    <Field label="群目标">
                      <Input value={bbGoal} onChange={(e) => setBbGoal(e.target.value)} />
                    </Field>
                    <Field label="关联工作流（逗号分隔）">
                      <Input value={bbFlows} onChange={(e) => setBbFlows(e.target.value)} />
                    </Field>
                    <Field label="共识笔记（每行一条）">
                      <Textarea
                        rows={5}
                        value={bbNotes}
                        onChange={(e) => setBbNotes(e.target.value)}
                      />
                    </Field>
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                      <Button variant="ghost" size="sm" onClick={() => setEditingBb(false)}>
                        取消
                      </Button>
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={bbSaving}
                        onClick={() => void saveBb()}
                      >
                        <Check size={13} strokeWidth={1.5} /> {bbSaving ? "保存中…" : "保存黑板"}
                      </Button>
                    </div>
                  </div>
                ) : (
                  <div className="zf-room-blackboard-card">
                    <div>目标：{roomDetail.room.blackboard.goal || "未设置"}</div>
                    {roomDetail.room.blackboard.linked_flow_ids.length > 0 && (
                      <div>关联：{roomDetail.room.blackboard.linked_flow_ids.join("、")}</div>
                    )}
                    {roomDetail.room.blackboard.notes.length > 0 ? (
                      roomDetail.room.blackboard.notes.map((n, idx) => (
                        <div key={`${idx}-${n}`}>· {n}</div>
                      ))
                    ) : (
                      <div style={{ color: "var(--zf-text-muted)" }}>暂无共识笔记</div>
                    )}
                  </div>
                )}
              </div>
            )}

            {activeTab === "actions" && (
              <div className="zf-bot-modal-card">
                <div className="zf-asst-section-title">
                  <span className="zf-tabular">
                    未完成行动项（{roomDetail.active_actions.length}）
                  </span>
                </div>
                {roomDetail.active_actions.length === 0 ? (
                  <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                    暂无未完成行动项
                  </div>
                ) : (
                  <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    {roomDetail.active_actions.map((a) => (
                      <div key={a.id} className="zf-asst-list-row">
                        <span>{a.title}</span>
                        <Button
                          variant="ghost"
                          size="icon"
                          title="标记完成"
                          aria-label="标记完成"
                          onClick={() => {
                            void api
                              .doneActionItem(a.id)
                              .then(() => api.showRoom(roomDetail.room.id))
                              .then(onRoomUpdated);
                          }}
                        >
                          <Check size={13} strokeWidth={1.5} />
                        </Button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {activeTab === "advanced" && (
              <>
                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>协作策略与外部桥接</span>
                  </div>
                  <div className="zf-room-meta-grid">
                    <div className="zf-room-meta-item">
                      <span className="zf-room-meta-label">防循环委托上限</span>
                      <span className="zf-room-meta-value zf-tabular">
                        {roomDetail.room.max_bot_hops} 跳
                      </span>
                    </div>
                    <div className="zf-room-meta-item">
                      <span className="zf-room-meta-label">外部群聊桥接</span>
                      <span className="zf-room-meta-value">
                        {roomDetail.room.external_channel_kind
                          ? `${roomDetail.room.external_channel_kind}（已连接）`
                          : "仅站内协作"}
                      </span>
                    </div>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>助手间显式委托</span>
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    <div className="zf-asst-field-grid-2">
                      <Field label="发起助手">
                        <Select
                          value={delegateFrom}
                          onValueChange={setDelegateFrom}
                          options={roomBotOptions}
                        />
                      </Field>
                      <Field label="目标助手">
                        <Select
                          value={delegateTo}
                          onValueChange={setDelegateTo}
                          options={roomBotOptions}
                        />
                      </Field>
                    </div>
                    <Field label="委托简报">
                      <Textarea
                        rows={3}
                        value={delegateBrief}
                        onChange={(e) => setDelegateBrief(e.target.value)}
                        placeholder="输入委托任务简报…"
                      />
                    </Field>
                    <div style={{ display: "flex", justifyContent: "flex-end" }}>
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={
                          delegating ||
                          !delegateFrom ||
                          !delegateTo ||
                          delegateFrom === delegateTo ||
                          !delegateBrief.trim()
                        }
                        onClick={() => void handleDelegate()}
                      >
                        <ArrowRightLeft size={13} strokeWidth={1.5} />{" "}
                        {delegating ? "委托中…" : "发起委托"}
                      </Button>
                    </div>
                  </div>
                </div>

                <div className="zf-bot-modal-card">
                  <div className="zf-asst-section-title">
                    <span>归档群聊</span>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                    }}
                  >
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      归档后群聊将从默认会话列表中隐藏，且无法继续发言。
                    </span>
                    <Button variant="ghost" size="sm" onClick={() => void handleArchive()}>
                      <Archive size={13} strokeWidth={1.5} /> 归档此群聊
                    </Button>
                  </div>
                </div>
              </>
            )}
          </div>
        </section>
      </div>
    </div>
  );
}

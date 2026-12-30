import { useEffect, useMemo, useState } from "react";
import {
  Archive,
  ArrowRightLeft,
  Check,
  ChevronRight,
  Pencil,
  UserPlus,
  X,
} from "lucide-react";
import { api } from "../../api";
import type { BotSummaryRecord, RoomDetailView } from "../../types";
import { Button, Field, Input, Select, Textarea, toast } from "../ui";
import { BotAvatar, HumanSelfAvatar } from "./BotAvatar";
import { buildDirectoryFromRoomDetail } from "./roomMentions";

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
 * 微信 / 飞书风格群信息抽屉（默认收起，点击群聊右上角设置图标展开）：
 * - 群成员头像网格与邀请入口；
 * - 群共享黑板在线编辑；
 * - 群行动项列表与一键完成；
 * - 高级区折叠收纳助手间委托与归档群聊。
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
  // 全部 Hooks 置顶
  const [editingBb, setEditingBb] = useState(false);
  const [bbGoal, setBbGoal] = useState("");
  const [bbFlows, setBbFlows] = useState("");
  const [bbNotes, setBbNotes] = useState("");
  const [bbSaving, setBbSaving] = useState(false);

  const [inviteBotId, setInviteBotId] = useState("");
  const [delegateFrom, setDelegateFrom] = useState("");
  const [delegateTo, setDelegateTo] = useState("");
  const [delegateBrief, setDelegateBrief] = useState("");

  useEffect(() => {
    setEditingBb(false);
  }, [roomDetail?.room.id]);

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
        .map((b) => ({ value: b.id, label: b.name })),
    ];
  }, [roomDetail, bots]);

  useEffect(() => {
    if (roomBotOptions.length >= 1 && !delegateFrom) {
      setDelegateFrom(roomBotOptions[0].value);
    }
    if (roomBotOptions.length >= 2 && !delegateTo) {
      setDelegateTo(roomBotOptions[1].value);
    }
  }, [roomBotOptions, delegateFrom, delegateTo]);

  if (!open || !roomDetail) return null;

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
      const updated = await api.inviteRoomMembers(roomDetail.room.id, [inviteBotId], []);
      onRoomUpdated(updated);
      setInviteBotId("");
      toast.ok("已邀请助手入群");
    } catch (e) {
      toast.err(`邀请失败：${String(e)}`);
    }
  };

  const handleDelegate = async () => {
    if (!delegateFrom || !delegateTo || !delegateBrief.trim()) return;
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
    <div className="zf-drawer-backdrop" onClick={onClose}>
      <aside
        className="zf-drawer-panel zf-asst-drawer"
        role="dialog"
        aria-modal="true"
        aria-label="群聊信息"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="zf-drawer-header">
          <div className="zf-drawer-title-group">
            <strong>{roomDetail.room.name}</strong>
          </div>
          <Button
            variant="ghost"
            size="icon"
            title="关闭群信息"
            aria-label="关闭群信息"
            onClick={onClose}
          >
            <X size={15} strokeWidth={1.5} />
          </Button>
        </div>

        <div className="zf-asst-drawer-body">
          {/* 板块 1：群成员头像网格 */}
          <div className="zf-asst-drawer-section">
            <div className="zf-asst-section-title">
              <span>群成员（{memberDirectory.length}）</span>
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
                    <span className="zf-room-member-role">{member.roleLabel}</span>
                  </div>
                );
              })}
            </div>
            {invitableOptions.length > 1 && (
              <div style={{ display: "flex", gap: 6, marginTop: 4 }}>
                <Select
                  value={inviteBotId}
                  onValueChange={setInviteBotId}
                  options={invitableOptions}
                />
                <Button variant="secondary" size="sm" disabled={!inviteBotId} onClick={() => void handleInvite()}>
                  <UserPlus size={13} strokeWidth={1.5} /> 邀请
                </Button>
              </div>
            )}
          </div>

          {/* 板块 2：群共享黑板 */}
          <div className="zf-asst-drawer-section">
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
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <Field label="群目标">
                  <Input value={bbGoal} onChange={(e) => setBbGoal(e.target.value)} />
                </Field>
                <Field label="关联工作流（逗号分隔）">
                  <Input value={bbFlows} onChange={(e) => setBbFlows(e.target.value)} />
                </Field>
                <Field label="共识笔记（每行一条）">
                  <Textarea rows={4} value={bbNotes} onChange={(e) => setBbNotes(e.target.value)} />
                </Field>
                <Button variant="primary" size="sm" disabled={bbSaving} onClick={() => void saveBb()}>
                  <Check size={13} strokeWidth={1.5} /> {bbSaving ? "保存中…" : "保存黑板"}
                </Button>
              </div>
            ) : (
              <div className="zf-room-blackboard-card">
                <div>目标：{roomDetail.room.blackboard.goal || "未设置"}</div>
                {roomDetail.room.blackboard.linked_flow_ids.length > 0 && (
                  <div>关联：{roomDetail.room.blackboard.linked_flow_ids.join("、")}</div>
                )}
                {roomDetail.room.blackboard.notes.map((n, idx) => (
                  <div key={`${idx}-${n}`}>· {n}</div>
                ))}
              </div>
            )}
          </div>

          {/* 板块 3：群行动项 */}
          <div className="zf-asst-drawer-section">
            <div className="zf-asst-section-title">
              <span>群行动项（{roomDetail.active_actions.length}）</span>
            </div>
            {roomDetail.active_actions.length === 0 ? (
              <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                暂无未完成行动项
              </div>
            ) : (
              roomDetail.active_actions.map((a) => (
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
                    <Check size={12} strokeWidth={1.5} />
                  </Button>
                </div>
              ))
            )}
          </div>

          {/* 板块 4：高级（默认折叠） */}
          <div className="zf-asst-drawer-section">
            <details className="zf-asst-accordion">
              <summary>
                <span>助手间委托与群管理</span>
                <ChevronRight size={13} strokeWidth={1.5} />
              </summary>
              <div className="zf-asst-accordion-body">
                <div style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                  防循环委托上限：{roomDetail.room.max_bot_hops} 跳
                </div>
                <div className="zf-asst-field-grid-2">
                  <Select value={delegateFrom} onValueChange={setDelegateFrom} options={roomBotOptions} />
                  <Select value={delegateTo} onValueChange={setDelegateTo} options={roomBotOptions} />
                </div>
                <Textarea
                  rows={2}
                  value={delegateBrief}
                  onChange={(e) => setDelegateBrief(e.target.value)}
                  placeholder="输入委托任务简报…"
                />
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={!delegateFrom || !delegateTo || !delegateBrief.trim()}
                  onClick={() => void handleDelegate()}
                >
                  <ArrowRightLeft size={13} strokeWidth={1.5} /> 发起委托
                </Button>
                <Button variant="ghost" size="sm" onClick={() => void handleArchive()}>
                  <Archive size={13} strokeWidth={1.5} /> 归档此群聊
                </Button>
              </div>
            </details>
          </div>
        </div>
      </aside>
    </div>
  );
}

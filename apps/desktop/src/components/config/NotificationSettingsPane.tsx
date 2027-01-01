import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Bell, Plus, Save, Send, Trash2 } from "lucide-react";
import { api } from "../../api";
import {
  Badge,
  Button,
  Checkbox,
  Chip,
  EmptyState,
  Field,
  Input,
  ListItem,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Select,
  toast,
} from "../ui";
import type {
  ChannelAccountRecord,
  ChannelContactRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  NotificationChannel,
} from "../../types";

export interface NotificationSettingsPaneProps {
  /** 在同一设置弹窗内跳转至「IM 通道与配对」分区 */
  onJumpToChannels?: () => void;
  /** 当已启用告警规则数量变化时通知外层刷新导航徽标 */
  onEnabledCountChange?: (count: number) => void;
}

const NOTIF_EVENT_OPTIONS: Array<{ id: string; label: string }> = [
  { id: "approval", label: "待审批" },
  { id: "failed", label: "失败" },
  { id: "completed", label: "完成" },
  { id: "conflict", label: "合并冲突" },
  { id: "watchdog", label: "失活告警" },
];

/**
 * 设置页「告警通知」面板：
 * - 通过已配置的全局 IM 渠道账号直发工作流待审批、失败、完成等告警通知（不经 AI，零 Token 消耗）；
 * - 允许直接复用已被助手绑定的全局 IM 账号；
 * - 顶部快捷跳转「管理全局 IM 账号」在当前设置弹窗内无缝切至「IM 通道与配对」。
 */
export function NotificationSettingsPane({
  onJumpToChannels,
  onEnabledCountChange,
}: NotificationSettingsPaneProps) {
  const [channels, setChannels] = useState<NotificationChannel[]>([]);
  const [imAccounts, setImAccounts] = useState<ChannelAccountRecord[]>([]);
  const [imPlugins, setImPlugins] = useState<ChannelPluginInfo[]>([]);
  const [imRooms, setImRooms] = useState<CollaborationRoomRecord[]>([]);
  const [imContacts, setImContacts] = useState<ChannelContactRecord[]>([]);
  const [selectedChId, setSelectedChId] = useState<string | null>(null);
  const [chName, setChName] = useState("");
  const [chAccountId, setChAccountId] = useState("");
  const [chTargetId, setChTargetId] = useState("");
  const [chTargetLabel, setChTargetLabel] = useState("");
  const [chEnabled, setChEnabled] = useState(true);
  const [chEvents, setChEvents] = useState<string[]>(["approval", "failed", "completed"]);
  const [savingCh, setSavingCh] = useState(false);
  const [testingChId, setTestingChId] = useState<string | null>(null);

  const onEnabledCountChangeRef = useRef(onEnabledCountChange);
  onEnabledCountChangeRef.current = onEnabledCountChange;

  const loadChannels = useCallback(async () => {
    try {
      const [list, accounts, plugins, rooms] = await Promise.all([
        api.listNotificationChannels(),
        api.listChannelAccounts(),
        api.listChannelPlugins(),
        api.listRooms(false).catch(() => []),
      ]);
      setChannels(list);
      setImAccounts(accounts);
      setImPlugins(plugins);
      setImRooms(rooms);
      onEnabledCountChangeRef.current?.(list.filter((c) => c.enabled).length);
    } catch (e) {
      toast.err(`加载 IM 告警通知失败：${String(e)}`);
    }
  }, []);

  useEffect(() => {
    void loadChannels();
  }, [loadChannels]);

  // 选中某个全局 IM 账号时拉取已知群聊与联系人供快捷选择目标
  useEffect(() => {
    if (!chAccountId) {
      setImContacts([]);
      return;
    }
    let alive = true;
    void api
      .listChannelContacts(chAccountId, 50)
      .then((list) => {
        if (alive) setImContacts(list);
      })
      .catch(() => {
        if (alive) setImContacts([]);
      });
    return () => {
      alive = false;
    };
  }, [chAccountId]);

  const resolveImPluginLabel = useCallback(
    (kind: string) => imPlugins.find((p) => p.kind === kind)?.display_name ?? kind,
    [imPlugins]
  );

  // 允许复用全部全局 IM 账号（包含已被助手绑定的账号），均正常可选
  const imAccountOptions = useMemo(
    () => [
      { value: "", label: "选择全局 IM 账号" },
      ...imAccounts.map((acc) => {
        const pluginLabel = resolveImPluginLabel(acc.kind);
        const ownerSuffix = acc.bound_bot_id
          ? ` · 已绑定助手：${acc.bound_bot_name || acc.bound_bot_id}（告警可共用）`
          : " · 未绑定助手";
        return {
          value: acc.id,
          label: `${acc.display_name}（${pluginLabel}）${ownerSuffix}`,
          textLabel: `${acc.display_name} ${pluginLabel} ${acc.bound_bot_name || ""}`,
        };
      }),
    ],
    [imAccounts, resolveImPluginLabel]
  );

  // 合并联系人与绑定该账号的外部协作群，生成已知目标快捷选项
  const knownTargetOptions = useMemo(() => {
    if (!chAccountId) return [];
    const seen = new Set<string>();
    const opts: Array<{ value: string; label: string; rawLabel: string }> = [];
    for (const r of imRooms) {
      if (r.external_account_id === chAccountId && r.external_chat_id) {
        const tid = r.external_chat_id.trim();
        if (tid && !seen.has(tid)) {
          seen.add(tid);
          opts.push({
            value: tid,
            label: `协作群：${r.name}（${tid}）`,
            rawLabel: r.name,
          });
        }
      }
    }
    for (const c of imContacts) {
      const tid = (c.chat_kind === "direct" ? c.external_user_id : c.external_chat_id).trim();
      if (!tid || seen.has(tid)) continue;
      seen.add(tid);
      const kindLabel = c.chat_kind === "direct" ? "私聊" : "群聊";
      const disp = c.display_name?.trim() || tid;
      opts.push({
        value: tid,
        label: `${kindLabel}：${disp}（${tid}）`,
        rawLabel: disp,
      });
    }
    return opts;
  }, [chAccountId, imRooms, imContacts]);

  const selectChannelForEdit = (ch: NotificationChannel | null) => {
    if (!ch) {
      setSelectedChId(null);
      setChName("");
      setChAccountId(imAccounts[0]?.id ?? "");
      setChTargetId("");
      setChTargetLabel("");
      setChEnabled(true);
      setChEvents(["approval", "failed", "completed"]);
      return;
    }
    setSelectedChId(ch.id);
    setChName(ch.name);
    setChAccountId(ch.channel_account_id || "");
    setChTargetId(ch.target_id || "");
    setChTargetLabel(ch.target_label || "");
    setChEnabled(ch.enabled);
    setChEvents(ch.events.length > 0 ? ch.events : ["approval", "failed"]);
  };

  const handleSaveChannel = async () => {
    if (!chName.trim() || !chAccountId.trim() || !chTargetId.trim()) {
      toast.warn("请填写规则名称、选择全局 IM 账号并填写目标会话 ID");
      return;
    }
    setSavingCh(true);
    try {
      const saved = await api.saveNotificationChannel({
        id: selectedChId,
        name: chName.trim(),
        kind: "im_channel",
        channel_account_id: chAccountId.trim(),
        target_id: chTargetId.trim(),
        target_label: chTargetLabel.trim() || null,
        enabled: chEnabled,
        events: chEvents,
      });
      await loadChannels();
      setSelectedChId(saved.id);
      toast.ok(`已保存 IM 告警规则「${saved.name}」`);
    } catch (e) {
      toast.err(`保存告警规则失败：${String(e)}`);
    } finally {
      setSavingCh(false);
    }
  };

  const handleTestChannel = async (id: string) => {
    setTestingChId(id);
    try {
      const res = await api.testNotificationChannel(id);
      if (res.ok) {
        toast.ok(res.message);
      } else {
        toast.err(res.message);
      }
    } catch (e) {
      toast.err(`测试发送失败：${String(e)}`);
    } finally {
      setTestingChId(null);
    }
  };

  const handleDeleteChannel = async (id: string) => {
    try {
      await api.deleteNotificationChannel(id);
      await loadChannels();
      selectChannelForEdit(null);
      toast.info("已删除 IM 告警规则");
    } catch (e) {
      toast.err(`删除告警规则失败：${String(e)}`);
    }
  };

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--zf-gap)",
        flex: "1 1 auto",
        minHeight: 0,
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          flexWrap: "wrap",
          padding: "10px 14px",
          borderRadius: "var(--zf-radius-lg)",
          border: "1px solid var(--zf-border-subtle)",
          background: "var(--zf-bg-surface)",
          fontSize: "var(--zf-text-xs)",
          color: "var(--zf-text-secondary)",
        }}
      >
        <span style={{ flex: "1 1 280px", minWidth: 0 }}>
          通过已配置的全局 IM 渠道账号直发工作流告警与运行通知（不经过 AI 推理，零 Token 消耗）；支持直接复用已被助手绑定的 IM 账号。
        </span>
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
          {selectedChId !== null && (
            <Button variant="primary" size="sm" onClick={() => selectChannelForEdit(null)}>
              <Plus size={13} strokeWidth={1.5} /> 新建告警规则
            </Button>
          )}
          {onJumpToChannels && (
            <Button variant="secondary" size="sm" onClick={onJumpToChannels}>
              管理全局 IM 账号
            </Button>
          )}
        </div>
      </div>

      <div className="zf-config-split" style={{ minHeight: 420 }}>
        <Panel>
          <PanelHeader title="已配置 IM 告警" icon={<Bell size={14} strokeWidth={1.5} />} />
          <PanelBody className="zf-market-list-body">
            {channels.length === 0 ? (
              <EmptyState
                icon={<Bell size={18} strokeWidth={1.5} />}
                title="暂未配置 IM 告警规则"
                description="选择全局 IM 账号与目标群聊/用户后，工作流待审批、失败、完成等事件将直接推送到对应会话，不经 AI。"
              />
            ) : (
              channels.map((ch) => {
                const acc = imAccounts.find((a) => a.id === ch.channel_account_id);
                const accLabel = acc ? acc.display_name : ch.channel_account_id || "未绑定账号";
                const pluginLabel = acc ? resolveImPluginLabel(acc.kind) : ch.kind;
                const targetDisplay = ch.target_label || ch.target_id || "未设置目标";
                return (
                  <ListItem
                    key={ch.id}
                    bordered
                    selected={selectedChId === ch.id}
                    onClick={() => selectChannelForEdit(ch)}
                    title={ch.name}
                    subtitle={
                      <span className="zf-text-2xs zf-text-muted">
                        {accLabel} → {targetDisplay} ·{" "}
                        {ch.events.length > 0 ? `${ch.events.length} 类事件` : "全部事件"}
                      </span>
                    }
                    trailing={
                      <Badge variant={ch.enabled ? "ok" : "neutral"} dot>
                        {ch.enabled ? "已启用" : "已停用"}
                      </Badge>
                    }
                    tags={
                      <>
                        <Badge variant="info">{pluginLabel}</Badge>
                        {acc?.bound_bot_id && (
                          <Badge variant="accent">
                            共用：{acc.bound_bot_name || acc.bound_bot_id}
                          </Badge>
                        )}
                      </>
                    }
                  />
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          <PanelHeader
            title={selectedChId ? "编辑 IM 告警通知" : "新建 IM 告警通知"}
            icon={<Send size={14} strokeWidth={1.5} />}
            actions={
              selectedChId ? (
                <div style={{ display: "inline-flex", gap: 6 }}>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={testingChId === selectedChId}
                    onClick={() => void handleTestChannel(selectedChId)}
                  >
                    <Send size={12} strokeWidth={1.5} />{" "}
                    {testingChId === selectedChId ? "发送中…" : "测试推送"}
                  </Button>
                  <Button
                    variant="danger"
                    size="sm"
                    onClick={() => void handleDeleteChannel(selectedChId)}
                  >
                    <Trash2 size={12} strokeWidth={1.5} /> 删除
                  </Button>
                </div>
              ) : undefined
            }
          />
          <PanelBody style={{ gap: 12 }}>
            <Field label="规则名称">
              <Input
                value={chName}
                onChange={(e) => setChName(e.target.value)}
                placeholder="研发值守飞书告警群"
              />
            </Field>

            <Field
              label="全局 IM 账号"
              hint="支持直接复用已被助手绑定的全局 IM 账号；发送告警消息不经 AI 处理"
            >
              {imAccounts.length === 0 ? (
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    padding: "8px 12px",
                    borderRadius: "var(--zf-radius-md)",
                    border: "1px solid var(--zf-border-subtle)",
                    background: "var(--zf-bg-canvas)",
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-muted)",
                  }}
                >
                  <span>尚未配置任何全局 IM 账号</span>
                  {onJumpToChannels && (
                    <Button variant="secondary" size="sm" onClick={onJumpToChannels}>
                      前往设置添加
                    </Button>
                  )}
                </div>
              ) : (
                <Select
                  value={chAccountId}
                  onValueChange={(nextAccId) => {
                    setChAccountId(nextAccId);
                  }}
                  options={imAccountOptions}
                />
              )}
            </Field>

            {knownTargetOptions.length > 0 && (
              <Field label="选择已知会话（快捷填充）">
                <Select
                  value={knownTargetOptions.some((o) => o.value === chTargetId) ? chTargetId : ""}
                  onValueChange={(val) => {
                    const hit = knownTargetOptions.find((o) => o.value === val);
                    if (hit) {
                      setChTargetId(hit.value);
                      setChTargetLabel(hit.rawLabel);
                    }
                  }}
                  options={[
                    { value: "", label: "从已知群聊或联系人中快捷选择…" },
                    ...knownTargetOptions.map((o) => ({
                      value: o.value,
                      label: o.label,
                    })),
                  ]}
                />
              </Field>
            )}

            <div className="zf-form-grid-2">
              <Field label="目标会话 / 用户 ID" hint="oc_... / ou_...">
                <Input
                  value={chTargetId}
                  onChange={(e) => setChTargetId(e.target.value)}
                  placeholder="oc_xxxxxxxxxx"
                />
              </Field>
              <Field label="目标备注名" hint="可选">
                <Input
                  value={chTargetLabel}
                  onChange={(e) => setChTargetLabel(e.target.value)}
                  placeholder="研发值守飞书群"
                />
              </Field>
            </div>

            <Field
              label="订阅事件"
              hint="若同一飞书群已由助手推送交互审批卡片，可取消勾选“待审批”避免重复提醒"
            >
              <div className="zf-studio-toggle-chips">
                {NOTIF_EVENT_OPTIONS.map((ev) => {
                  const active = chEvents.includes(ev.id);
                  return (
                    <Chip
                      key={ev.id}
                      active={active}
                      onClick={() =>
                        setChEvents((prev) =>
                          active ? prev.filter((x) => x !== ev.id) : [...prev, ev.id]
                        )
                      }
                    >
                      {ev.label}
                    </Chip>
                  );
                })}
              </div>
            </Field>

            <Checkbox checked={chEnabled} onChange={setChEnabled} label="启用此 IM 告警通知" />
          </PanelBody>
          <PanelFooter>
            <div />
            <Button
              variant="primary"
              size="md"
              disabled={savingCh || imAccounts.length === 0}
              onClick={() => void handleSaveChannel()}
            >
              <Save size={14} strokeWidth={1.5} /> {savingCh ? "保存中…" : "保存"}
            </Button>
          </PanelFooter>
        </Panel>
      </div>
    </div>
  );
}

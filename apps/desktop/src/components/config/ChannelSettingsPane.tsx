import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  Link2,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  ShieldCheck,
  Trash2,
  Unplug,
  X,
} from "lucide-react";
import { api } from "../../api";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../../stores/hostStore";
import {
  HostScopeBar,
  RemoteHostOfflineState,
} from "../remote/HostScopeBar";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelHeader,
  Select,
  toast,
  type BadgeVariant,
} from "../ui";
import type {
  ChannelAccountRecord,
  ChannelPairingRecord,
  ChannelPluginInfo,
  HostId,
} from "../../types";

interface ChannelConflictItem {
  key: string;
  kind: string;
  appId: string;
  hostNames: string[];
}

/** 按 `(kind, app_id)` 聚合跨主机已启用账号，严格以 `hostId` 去重，同名不同机自动附带 `hostId` 区分。 */
export function detectChannelConflicts(
  entries: ReadonlyArray<{
    hostId: HostId;
    hostName: string;
    accounts: ReadonlyArray<Pick<ChannelAccountRecord, "kind" | "app_id" | "enabled">>;
  }>
): ChannelConflictItem[] {
  const bucket = new Map<
    string,
    { kind: string; appId: string; hostMap: Map<HostId, string> }
  >();
  for (const item of entries) {
    for (const acc of item.accounts) {
      if (!acc.enabled) continue;
      const appId = acc.app_id.trim();
      if (!appId) continue;
      const kind = acc.kind.trim().toLowerCase();
      const key = `${kind}:${appId}`;
      let entry = bucket.get(key);
      if (!entry) {
        entry = { kind: acc.kind, appId, hostMap: new Map() };
        bucket.set(key, entry);
      }
      entry.hostMap.set(item.hostId, item.hostName);
    }
  }

  const found: ChannelConflictItem[] = [];
  for (const [key, entry] of bucket.entries()) {
    if (entry.hostMap.size <= 1) continue;
    const rawNames = [...entry.hostMap.values()];
    const hasDuplicateName = new Set(rawNames).size < rawNames.length;
    const hostNames = [...entry.hostMap.entries()].map(([hostId, hostName]) =>
      hasDuplicateName ? `${hostName} (${hostId})` : hostName
    );
    found.push({
      key,
      kind: entry.kind,
      appId: entry.appId,
      hostNames,
    });
  }
  return found;
}

export interface ChannelSettingsPaneProps {
  /** 可选：外部受控作用域主机 ID。 */
  hostId?: HostId;
  /** 可选：作用域主机切换回调。 */
  onHostChange?: (hostId: HostId) => void;
}

/**
 * 设置页「IM 通道与配对」独立圆角卡片页（完全由 `zeroflow:channel` 插件驱动）：
 * - 支持通过 `HostScopeBar` 按主机独立管理 IM 通道账号与配对审批；
 * - 自动检测本机与各已连接远端主机之间是否存在同 `(platform, app_id)` 同时启用的冲突；
 * - 集中审批陌生私聊配对码。
 */
export function ChannelSettingsPane({
  hostId: controlledHostId,
  onHostChange,
}: ChannelSettingsPaneProps = {}) {
  const { hosts, statuses } = useHostStore();
  const [innerHostId, setInnerHostId] = useState<HostId>(LOCAL_HOST_ID);
  const activeHostId = controlledHostId ?? innerHostId;
  const isLocalScope = activeHostId === LOCAL_HOST_ID;
  const activeHostStatus = !isLocalScope
    ? statuses[activeHostId] ?? makeDisconnectedHostStatus(activeHostId)
    : null;
  const isTargetOffline = Boolean(!isLocalScope && activeHostStatus?.phase !== "connected");
  const hostScopeGenRef = useRef(0);
  const loadReqSeqRef = useRef(0);
  const conflictReqSeqRef = useRef(0);
  const activeHostIdRef = useRef<HostId>(activeHostId);
  activeHostIdRef.current = activeHostId;
  const hostsRef = useRef(hosts);
  hostsRef.current = hosts;

  const [plugins, setPlugins] = useState<ChannelPluginInfo[]>([]);
  const [accounts, setAccounts] = useState<ChannelAccountRecord[]>([]);
  const [pairings, setPairings] = useState<ChannelPairingRecord[]>([]);
  const [conflicts, setConflicts] = useState<ChannelConflictItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [modalOpen, setModalOpen] = useState(false);

  const [formKind, setFormKind] = useState("feishu");
  const [formId, setFormId] = useState("");
  const [formName, setFormName] = useState("");
  const [formRegion, setFormRegion] = useState("");
  const [formAppId, setFormAppId] = useState("");
  const [formAppSecret, setFormAppSecret] = useState("");
  const [formSecretRef, setFormSecretRef] = useState("");
  const [editingAccount, setEditingAccount] = useState<ChannelAccountRecord | null>(null);
  const [bgServiceBusy, setBgServiceBusy] = useState(false);
  const [bgServiceMessage, setBgServiceMessage] = useState<string | null>(null);

  const connectedRemoteIds = useMemo(
    () =>
      hosts
        .filter((h) => statuses[h.id]?.phase === "connected")
        .map((h) => h.id)
        .sort(),
    [hosts, statuses]
  );
  const connectedRemoteIdsKey = connectedRemoteIds.join(",");

  const handleSelectHost = useCallback(
    (nextHostId: HostId) => {
      if (controlledHostId === undefined) {
        setInnerHostId(nextHostId);
      }
      onHostChange?.(nextHostId);
      setModalOpen(false);
      setEditingAccount(null);
      setBgServiceMessage(null);
    },
    [controlledHostId, onHostChange]
  );

  // 扫描本机与所有已连接远端主机，检查是否存在相同 (platform, app_id) 同时启用（按 hostId 去重）
  const checkCrossHostConflicts = useCallback(async () => {
    const seq = ++conflictReqSeqRef.current;
    if (!connectedRemoteIdsKey) {
      setConflicts([]);
      return;
    }
    const remoteIds = connectedRemoteIdsKey.split(",").filter(Boolean);
    const currentHosts = hostsRef.current;
    const targets: Array<{ id: HostId; label: string }> = [
      { id: LOCAL_HOST_ID, label: "本机" },
      ...remoteIds.map((id) => ({
        id,
        label: currentHosts.find((h) => h.id === id)?.name ?? id,
      })),
    ];

    const settled = await Promise.allSettled(
      targets.map(async (target) => ({
        hostId: target.id,
        hostName: target.label,
        accounts: await api.forHost(target.id).listChannelAccounts(),
      }))
    );
    if (seq !== conflictReqSeqRef.current) return;

    const entries = settled.flatMap((item) =>
      item.status === "fulfilled" ? [item.value] : []
    );
    setConflicts(detectChannelConflicts(entries));
  }, [connectedRemoteIdsKey]);

  const loadAll = useCallback(async () => {
    const targetHostId = activeHostId;
    const scopeGen = hostScopeGenRef.current;
    const loadSeq = ++loadReqSeqRef.current;
    if (isTargetOffline) {
      setPlugins([]);
      setAccounts([]);
      setPairings([]);
      setLoading(false);
      return;
    }
    setLoading(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const [plugs, accs, pairs] = await Promise.all([
        hostApi.listChannelPlugins(),
        hostApi.listChannelAccounts(),
        hostApi.listChannelPairings(false),
      ]);
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== loadSeq
      ) {
        return;
      }
      setPlugins(plugs);
      setAccounts(accs);
      setPairings(pairs);
    } catch (e) {
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== loadSeq
      ) {
        return;
      }
      toast.err(`加载 IM 通道失败：${String(e)}`);
    } finally {
      if (
        activeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        loadReqSeqRef.current === loadSeq
      ) {
        setLoading(false);
      }
    }
  }, [activeHostId, isTargetOffline]);

  useEffect(() => {
    // 仅在主机或在线态切换时递增作用域代际并清空旧主机状态（与列表刷新解耦）
    hostScopeGenRef.current += 1;
    setPlugins([]);
    setAccounts([]);
    setPairings([]);
    setBusyId(null);
    setBgServiceBusy(false);
    setModalOpen(false);
    setEditingAccount(null);
    void loadAll();
  }, [loadAll]);

  // 仅在在线远端主机集合变化时自动重扫跨机冲突（避免挂载双发及无关刷新）
  useEffect(() => {
    void checkCrossHostConflicts();
  }, [checkCrossHostConflicts]);

  const activePlugin = useMemo(
    () => plugins.find((p) => p.kind === formKind) ?? plugins[0] ?? null,
    [plugins, formKind]
  );

  const pluginOptions = useMemo(() => {
    if (plugins.length > 0) {
      return plugins.map((p) => ({
        value: p.kind,
        label: p.loaded ? p.display_name : `${p.display_name}（未加载）`,
      }));
    }
    return [{ value: "feishu", label: "飞书 / Lark（待加载插件）" }];
  }, [plugins]);

  const regionOptions = useMemo(() => {
    if (activePlugin && activePlugin.regions.length > 0) {
      return activePlugin.regions;
    }
    return [{ value: "default", label: "默认区域" }];
  }, [activePlugin]);

  const resolvePluginLabel = (kind: string) =>
    plugins.find((p) => p.kind === kind)?.display_name ?? kind;

  const resolveRegionLabel = (kind: string, region: string) =>
    plugins.find((p) => p.kind === kind)?.regions.find((r) => r.value === region)?.label ?? region;

  const openCreateModal = () => {
    const firstPlugin = plugins[0];
    setEditingAccount(null);
    setFormKind(firstPlugin?.kind ?? "feishu");
    setFormId("");
    setFormName("");
    setFormRegion(firstPlugin?.regions[0]?.value ?? "default");
    setFormAppId("");
    setFormAppSecret("");
    setFormSecretRef("");
    setModalOpen(true);
  };

  const openEditModal = (acc: ChannelAccountRecord) => {
    setEditingAccount(acc);
    setFormKind(acc.kind);
    setFormId(acc.id);
    setFormName(acc.display_name);
    setFormRegion(acc.region);
    setFormAppId(acc.app_id);
    setFormAppSecret("");
    setFormSecretRef(acc.secret_ref.startsWith("vault:") ? "" : acc.secret_ref);
    setModalOpen(true);
  };

  const handleSaveAccount = async () => {
    if (!formId.trim() || !formAppId.trim()) {
      toast.err("请填写账号 ID 与应用 / 机器人 ID");
      return;
    }
    const isEditing = editingAccount !== null;
    if (!isEditing && !formAppSecret.trim() && !formSecretRef.trim()) {
      toast.err("请填写通道密钥（将由 ZeroFlow 内置保险箱加密保存）");
      return;
    }
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBusyId("__save__");
    try {
      const hostApi = api.forHost(targetHostId);
      const savedId = formId.trim();
      const shouldEnable = editingAccount?.enabled ?? true;
      await hostApi.upsertChannelAccount({
        id: savedId,
        kind: formKind,
        display_name: formName.trim() || savedId,
        region: formRegion || regionOptions[0]?.value || "default",
        transport: "websocket",
        app_id: formAppId.trim(),
        app_secret: formAppSecret.trim() || null,
        secret_ref: formSecretRef.trim() || "",
        enabled: shouldEnable,
      });
      if (isStale()) return;
      setModalOpen(false);
      setEditingAccount(null);
      if (shouldEnable) {
        try {
          await hostApi.connectChannelAccount(savedId);
          if (isStale()) return;
          toast.ok(isEditing ? "已更新并自动连接 IM 通道" : "已保存并自动连接 IM 通道");
        } catch (connectErr) {
          if (isStale()) return;
          toast.err(
            `已保存账号，但自动连接失败：${String(connectErr)}（请检查凭据或在平台后台开启长连接）`
          );
        }
      } else {
        toast.ok(isEditing ? "已更新 IM 通道账号" : "已保存 IM 通道账号");
      }
      if (!isStale()) {
        await loadAll();
        void checkCrossHostConflicts();
      }
    } catch (e) {
      if (isStale()) return;
      toast.err(`保存失败：${String(e)}`);
    } finally {
      if (!isStale()) {
        setBusyId(null);
      }
    }
  };

  const handleTest = async (id: string) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBusyId(id);
    try {
      const res = await api.forHost(targetHostId).testChannelAccount(id);
      if (isStale()) return;
      toast.ok(`探测成功（open_id: ${res.bot_external_id || "未知"}）`);
      await loadAll();
    } catch (e) {
      if (isStale()) return;
      toast.err(`探测失败：${String(e)}`);
      await loadAll();
    } finally {
      if (!isStale()) {
        setBusyId(null);
      }
    }
  };

  const handleConnectToggle = async (acc: ChannelAccountRecord) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBusyId(acc.id);
    try {
      const hostApi = api.forHost(targetHostId);
      if (acc.status === "connected") {
        await hostApi.disconnectChannelAccount(acc.id);
        if (isStale()) return;
        toast.ok(`已断开「${acc.display_name}」`);
      } else {
        await hostApi.connectChannelAccount(acc.id);
        if (isStale()) return;
        toast.ok(`已建立长连接「${acc.display_name}」`);
      }
      await loadAll();
      void checkCrossHostConflicts();
    } catch (e) {
      if (isStale()) return;
      toast.err(`操作失败：${String(e)}`);
      await loadAll();
    } finally {
      if (!isStale()) {
        setBusyId(null);
      }
    }
  };

  const handleRemove = async (acc: ChannelAccountRecord) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBusyId(acc.id);
    try {
      await api.forHost(targetHostId).removeChannelAccount(acc.id);
      if (isStale()) return;
      toast.ok(`已移除账号「${acc.display_name}」`);
      await loadAll();
      void checkCrossHostConflicts();
    } catch (e) {
      if (isStale()) return;
      toast.err(`移除失败：${String(e)}`);
    } finally {
      if (!isStale()) {
        setBusyId(null);
      }
    }
  };

  const handlePairing = async (code: string, approve: boolean) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBusyId(code);
    try {
      const hostApi = api.forHost(targetHostId);
      if (approve) {
        await hostApi.approveChannelPairing(code);
        if (isStale()) return;
        toast.ok(`已批准配对码 ${code}`);
      } else {
        await hostApi.rejectChannelPairing(code);
        if (isStale()) return;
        toast.ok(`已拒绝配对码 ${code}`);
      }
      await loadAll();
    } catch (e) {
      if (isStale()) return;
      toast.err(`审批失败：${String(e)}`);
    } finally {
      if (!isStale()) {
        setBusyId(null);
      }
    }
  };

  const handleToggleBackgroundService = async (install: boolean) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen;
    setBgServiceBusy(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const res = install
        ? await hostApi.installDaemonService(false)
        : await hostApi.uninstallDaemonService(false);
      if (isStale()) return;
      setBgServiceMessage(res.message || (install ? "已开启后台常驻服务" : "已移除后台常驻服务"));
      toast.ok(res.message || (install ? "已开启后台常驻服务" : "已移除后台常驻服务"));
    } catch (e) {
      if (isStale()) return;
      toast.err(`${install ? "开启" : "移除"}后台常驻服务失败：${String(e)}`);
    } finally {
      if (!isStale()) {
        setBgServiceBusy(false);
      }
    }
  };

  const statusVariant = (status: string): BadgeVariant => {
    switch (status) {
      case "connected":
      case "approved":
        return "ok";
      case "ready":
      case "pending":
        return "warn";
      case "error":
      case "rejected":
        return "err";
      default:
        return "neutral";
    }
  };

  const statusLabel = (status: string): string => {
    switch (status) {
      case "connected":
        return "已连接";
      case "ready":
        return "就绪";
      case "error":
        return "异常";
      case "pending":
        return "待审批";
      case "approved":
        return "已批准";
      case "rejected":
        return "已拒绝";
      default:
        return "未连接";
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
      <HostScopeBar
        selectedHostId={activeHostId}
        onSelectHost={handleSelectHost}
      />

      {conflicts.length > 0 && (
        <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
          检测到跨主机机器人长连接冲突：
          {conflicts
            .map(
              (c) =>
                `${c.kind} (${c.appId}) 同时在 ${c.hostNames.join("、")} 启用`
            )
            .join("；")}
          。建议仅保留一台主机启用相同机器人，避免重复消费事件。
        </NoticeBanner>
      )}

      {isTargetOffline ? (
        <Panel>
          <PanelBody>
            <RemoteHostOfflineState hostId={activeHostId} resourceLabel="IM 通道与配对配置" />
          </PanelBody>
        </Panel>
      ) : (
        <>
      {/* 已发现的 IM 通道插件清单 */}
      <Panel>
        <PanelHeader
          title="已接入的 IM 通道插件"
          actions={
            <Button variant="ghost" size="sm" onClick={() => void loadAll()} disabled={loading}>
              <RefreshCw size={13} strokeWidth={1.5} /> 刷新
            </Button>
          }
        />
        <PanelBody style={{ gap: 8 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            IM 通道能力完全通过 zeroflow:channel 插件接入；安装新的通道插件（如钉钉、企业微信、Slack、Telegram）后，将自动出现在此处与各助手的「IM 通道」配置中。
          </div>
          {plugins.length === 0 ? (
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
              暂未发现已加载的 IM 通道插件，请先在「系统扩展」中安装并启用通道插件。
            </div>
          ) : (
            <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
              {plugins.map((p) => (
                <div
                  key={p.plugin_id}
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 8,
                    padding: "8px 12px",
                    borderRadius: "var(--zf-radius-md)",
                    border: "1px solid var(--zf-border-subtle)",
                    background: "var(--zf-bg-canvas)",
                    fontSize: "var(--zf-text-xs)",
                  }}
                >
                  <span style={{ fontWeight: 500, color: "var(--zf-text-primary)" }}>
                    {p.display_name}
                  </span>
                  <Badge variant={p.loaded ? "ok" : "neutral"}>
                    {p.loaded ? "已加载" : "未加载"}
                  </Badge>
                </div>
              ))}
            </div>
          )}
        </PanelBody>
      </Panel>

      {/* IM 通道账号总览 */}
      <Panel>
        <PanelHeader
          title="IM 通道账号"
          actions={
            <Button variant="primary" size="sm" onClick={openCreateModal}>
              <Plus size={13} strokeWidth={1.5} /> 添加通道账号
            </Button>
          }
        />
        <PanelBody style={{ gap: 8 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            在此统一管理全局 IM 通道账号（密钥由 ZeroFlow 内置保险箱加密托管）；每个全局账号最多绑定一个助手用于双向对话，同时可被「运维与度量 → IM 告警通知」直接复用发送通知。
          </div>
          {accounts.length === 0 ? (
            <EmptyState
              icon={<Link2 size={20} strokeWidth={1.5} />}
              title="尚未配置 IM 通道账号"
              description="选择已加载的通道插件并填写凭据后，即可绑定到任意助手并启用双向对话。"
              action={
                <Button variant="secondary" size="sm" onClick={openCreateModal}>
                  <Plus size={13} strokeWidth={1.5} /> 添加第一个账号
                </Button>
              }
            />
          ) : (
            accounts.map((acc) => (
              <div
                key={acc.id}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 12,
                  padding: "12px 16px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-canvas)",
                }}
              >
                <div style={{ minWidth: 0, display: "flex", flexDirection: "column", gap: 4 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <span
                      style={{
                        fontSize: "var(--zf-text-sm)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                      }}
                    >
                      {acc.display_name}
                    </span>
                    <Badge variant={statusVariant(acc.status)}>{statusLabel(acc.status)}</Badge>
                    <Badge variant="info">{resolvePluginLabel(acc.kind)}</Badge>
                    <Badge variant="neutral">{resolveRegionLabel(acc.kind, acc.region)}</Badge>
                    <Badge variant={acc.secret_ref.startsWith("vault:") ? "ok" : "neutral"}>
                      {acc.secret_ref.startsWith("vault:") ? "ZeroFlow 加密托管" : "环境变量引用"}
                    </Badge>
                    {acc.bound_bot_id ? (
                      <Badge variant="accent">
                        已绑定助手：{acc.bound_bot_name || acc.bound_bot_id}
                      </Badge>
                    ) : (
                      <Badge variant="neutral">未绑定助手</Badge>
                    )}
                  </div>
                  <div
                    className="zf-tabular"
                    style={{
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                      fontFamily: "var(--zf-font-mono)",
                    }}
                  >
                    {acc.id} · app_id={acc.app_id}
                    {acc.bot_external_id ? ` · open_id=${acc.bot_external_id}` : ""}
                  </div>
                  {acc.last_error && (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-err)" }}>
                      {acc.last_error}
                    </div>
                  )}
                </div>

                <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <Button
                    variant="ghost"
                    size="icon"
                    title="编辑账号"
                    aria-label="编辑账号"
                    disabled={busyId === acc.id}
                    onClick={() => openEditModal(acc)}
                  >
                    <Pencil size={13} strokeWidth={1.5} />
                  </Button>
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={busyId === acc.id}
                    onClick={() => void handleTest(acc.id)}
                  >
                    <ShieldCheck size={13} strokeWidth={1.5} /> 探测
                  </Button>
                  <Button
                    variant={acc.status === "connected" ? "secondary" : "primary"}
                    size="sm"
                    disabled={busyId === acc.id}
                    onClick={() => void handleConnectToggle(acc)}
                  >
                    {acc.status === "connected" ? (
                      <>
                        <Unplug size={13} strokeWidth={1.5} /> 断开
                      </>
                    ) : (
                      <>
                        <Plug size={13} strokeWidth={1.5} /> 连接
                      </>
                    )}
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon"
                    title="删除账号"
                    aria-label="删除账号"
                    disabled={busyId === acc.id}
                    onClick={() => void handleRemove(acc)}
                  >
                    <Trash2 size={13} strokeWidth={1.5} />
                  </Button>
                </div>
              </div>
            ))
          )}
        </PanelBody>
      </Panel>

      {/* 私聊配对审批 */}
      <Panel>
        <PanelHeader title="私聊配对审批" />
        <PanelBody style={{ gap: 8 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            陌生用户首次私聊启用配对策略的助手时会生成 6 位配对码，经批准后方可建立信任。
          </div>
          {pairings.length === 0 ? (
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)", padding: "8px 0" }}>
              暂无配对审批记录
            </div>
          ) : (
            pairings.map((p) => (
              <div
                key={p.code}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 12,
                  padding: "10px 14px",
                  borderRadius: "var(--zf-radius-md)",
                  border: "1px solid var(--zf-border-subtle)",
                  background: "var(--zf-bg-canvas)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                  <span
                    className="zf-tabular"
                    style={{
                      fontFamily: "var(--zf-font-mono)",
                      fontWeight: 600,
                      fontSize: "var(--zf-text-sm)",
                      color: "var(--zf-text-primary)",
                    }}
                  >
                    {p.code}
                  </span>
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                    {p.display_name}（{p.external_user_id}） · 账号 {p.account_id}
                  </span>
                  <Badge variant={statusVariant(p.status)}>{statusLabel(p.status)}</Badge>
                </div>
                {p.status === "pending" && (
                  <div style={{ display: "inline-flex", gap: 6 }}>
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={busyId === p.code}
                      onClick={() => void handlePairing(p.code, true)}
                    >
                      <Check size={13} strokeWidth={1.5} /> 批准
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={busyId === p.code}
                      onClick={() => void handlePairing(p.code, false)}
                    >
                      <X size={13} strokeWidth={1.5} /> 拒绝
                    </Button>
                  </div>
                )}
              </div>
            ))
          )}
        </PanelBody>
      </Panel>

      {/* 后台常驻服务（可选）：桌面端打开期间已自动运行 */}
      <Panel>
        <PanelHeader title="后台常驻服务（可选）" />
        <PanelBody style={{ gap: 10 }}>
          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)", lineHeight: 1.6 }}>
            桌面端打开期间，所有已连接的飞书 / IM 机器人与定时巡检均会自动在后台运行，无需任何手动启动操作。仅当你希望在关闭桌面窗口后仍保持机器人 24 小时在线时，才需要开启开机后台常驻服务。
          </div>
          {bgServiceMessage && (
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              {bgServiceMessage}
            </div>
          )}
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <Button
              variant="secondary"
              size="sm"
              disabled={bgServiceBusy}
              onClick={() => void handleToggleBackgroundService(true)}
            >
              {bgServiceBusy ? "处理中…" : "开启关闭窗口后保持在线"}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={bgServiceBusy}
              onClick={() => void handleToggleBackgroundService(false)}
            >
              移除后台常驻服务
            </Button>
          </div>
        </PanelBody>
      </Panel>

      <Modal
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        title={editingAccount ? `编辑通道账号：${editingAccount.display_name}` : "添加 IM 通道账号"}
        subtitle="密钥由 ZeroFlow 内置保险箱以 AES-256-GCM 加密保存，绝不明文落库。"
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={busyId === "__save__"}
              onClick={() => void handleSaveAccount()}
            >
              {busyId === "__save__" ? "保存中…" : "保存账号"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="IM 通道插件">
            <Select
              value={formKind}
              disabled={editingAccount !== null}
              onValueChange={(nextKind) => {
                setFormKind(nextKind);
                const plug = plugins.find((p) => p.kind === nextKind);
                setFormRegion(plug?.regions[0]?.value ?? "default");
              }}
              options={pluginOptions}
            />
          </Field>
          <Field label="账号 ID" hint="唯一标识，例如 my-im-bot">
            <Input
              value={formId}
              disabled={editingAccount !== null}
              onChange={(e) => setFormId(e.target.value)}
              placeholder="my-im-bot"
            />
          </Field>
          <Field label="显示名称">
            <Input
              value={formName}
              onChange={(e) => setFormName(e.target.value)}
              placeholder="协作机器人"
            />
          </Field>
          {regionOptions.length > 1 && (
            <Field label="服务区域">
              <Select value={formRegion} onValueChange={setFormRegion} options={regionOptions} />
            </Field>
          )}
          <Field label={activePlugin?.app_id_label ?? "App ID / Bot ID"}>
            <Input
              value={formAppId}
              onChange={(e) => setFormAppId(e.target.value)}
              placeholder={activePlugin?.app_id_placeholder ?? "输入应用或机器人 ID"}
            />
          </Field>
          <Field
            label={activePlugin?.secret_label ?? "App Secret / Token"}
            hint={editingAccount ? "留空保持当前已加密密钥不变" : "直接粘贴密钥，ZeroFlow 自动加密托管"}
          >
            <Input
              type="password"
              value={formAppSecret}
              onChange={(e) => setFormAppSecret(e.target.value)}
              placeholder={
                editingAccount
                  ? "已加密保存（留空保持不变）"
                  : activePlugin?.secret_placeholder ?? "粘贴通道密钥"
              }
            />
          </Field>
          <details style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
            <summary style={{ cursor: "pointer", userSelect: "none" }}>
              高级选项：使用外部环境变量引用
            </summary>
            <div style={{ marginTop: 8 }}>
              <Field label="密钥引用（可选）" hint="仅在未填写密钥明文时生效，如 env:IM_BOT_SECRET">
                <Input
                  value={formSecretRef}
                  onChange={(e) => setFormSecretRef(e.target.value)}
                  placeholder="env:IM_BOT_SECRET"
                />
              </Field>
            </div>
          </details>
        </div>
      </Modal>
        </>
      )}
    </div>
  );
}

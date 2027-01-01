import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { OpsAuditEvolutionPane } from "../components/ops/OpsAuditEvolutionPane";
import { RemoteHostOfflineState } from "../components/remote/HostScopeBar";
import {
  FederatedErrorsBanner,
  HostSourceBadge,
  resolveHostDisplayName,
} from "../components/remote/HostSourceBadge";
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  BarChart3,
  Bell,
  CheckCircle2,
  Clock,
  GitBranch,
  GitMerge,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Send,
  Shield,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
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
  Sheet,
  SheetHeader,
  StatusBadge,
  Tabs,
  toast,
  useWindowDragHandlers,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  getHostStatus,
  makeDisconnectedHostStatus,
  refreshHostRuntimes,
  subscribeHostEvent,
  useHostStore,
} from "../stores/hostStore";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";
import type {
  ChannelAccountRecord,
  ChannelContactRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  FlowMetricsSummary,
  FlowOverview,
  HostErrorItem,
  HostId,
  HostTagged,
  NotificationChannel,
  RuntimeView,
  WatchdogHealthItem,
  WorkspaceRecord,
  WorktreeInfo,
} from "../types";

export type OpsSection = "health" | "worktrees" | "metrics" | "audit" | "notifications";

interface Props {
  initialSection?: OpsSection;
  leadingSlot?: ReactNode;
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews: FlowOverview[];
  runtimeConfigs?: RuntimeView[];
  onJumpToFlowNode: (
    workspaceId: string,
    flowId: string,
    nodeKey?: string,
    hostId?: HostId
  ) => void;
  onOpenChannelSettings?: () => void;
}

const NOTIF_EVENT_OPTIONS: Array<{ id: string; label: string }> = [
  { id: "approval", label: "待审批" },
  { id: "failed", label: "失败" },
  { id: "completed", label: "完成" },
  { id: "conflict", label: "合并冲突" },
  { id: "watchdog", label: "失活告警" },
];

const AUTONOMY_LABELS: Record<string, { label: string; variant: "neutral" | "info" | "dynamic" }> = {
  strict: { label: "严控模式", variant: "neutral" },
  standard: { label: "标准模式", variant: "info" },
  unattended_overnight: { label: "无人值守过夜", variant: "dynamic" },
};

function formatDurationMs(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  const sec = Math.round(ms / 1000);
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

function formatDurationSec(sec: number): string {
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

function makeWsKey(hostId: HostId, wsId: string): string {
  return `${hostId}::${wsId}`;
}

export function OpsConsoleView({
  initialSection = "health",
  leadingSlot,
  workspaces,
  activeWorkspaceId,
  flowOverviews,
  runtimeConfigs = [],
  onJumpToFlowNode,
  onOpenChannelSettings,
}: Props) {
  const { hosts, statuses, runtimeConfigsByHost, loaded: hostsLoaded } = useHostStore();
  const hasRemoteHosts = hosts.length > 0;

  const [section, setSection] = useState<OpsSection>(initialSection);
  const dragHandlers = useWindowDragHandlers();

  // 联邦筛选（health / worktrees）与单主机作用域（metrics / audit / notifications）
  const [fedHostFilter, setFedHostFilter] = useState<string>("all");
  const [scopeHostId, setScopeHostId] = useState<HostId>(LOCAL_HOST_ID);

  // 联邦工作区与流程列表（用于工作区筛选、流程名称反查及度量/审计下拉联动）
  const [fedWorkspaces, setFedWorkspaces] = useState<HostTagged<WorkspaceRecord>[]>(() =>
    workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [fedFlows, setFedFlows] = useState<HostTagged<FlowOverview>[]>(() =>
    flowOverviews.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );

  // 1. Watchdog 健康状态（联邦聚合）
  const [healthEntries, setHealthEntries] = useState<HostTagged<WatchdogHealthItem>[]>([]);
  const [healthErrors, setHealthErrors] = useState<HostErrorItem[]>([]);
  const [loadingHealth, setLoadingHealth] = useState(false);
  const healthReqSeqRef = useRef(0);

  // 2. Worktree 池状态（联邦聚合）
  const [wtEntries, setWtEntries] = useState<HostTagged<WorktreeInfo>[]>([]);
  const [wtErrors, setWtErrors] = useState<HostErrorItem[]>([]);
  const [wtWsFilter, setWtWsFilter] = useState<string>("all");
  const [loadingWt, setLoadingWt] = useState(false);
  const [mergeTargetBranch, setMergeTargetBranch] = useState<string>("main");
  const [busyWtKey, setBusyWtKey] = useState<string | null>(null);
  const wtReqSeqRef = useRef(0);

  // 3. 工程度量状态（按 scopeHostId 隔离）
  const [metricsFlowId, setMetricsFlowId] = useState<string>("all");
  const [metrics, setMetrics] = useState<FlowMetricsSummary | null>(null);
  const [loadingMetrics, setLoadingMetrics] = useState(false);

  // 4. IM 告警通知状态（按 scopeHostId 隔离）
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

  // 严格分离单主机作用域代际与加载序号，防切机串数据或按钮 busy 锁死
  const scopeHostIdRef = useRef<HostId>(scopeHostId);
  const hostScopeGenRef = useRef(0);
  const metricsReqSeqRef = useRef(0);
  const channelsReqSeqRef = useRef(0);
  const contactsReqSeqRef = useRef(0);
  const hasLoadedFedMetaRef = useRef(false);
  // 记录当前在线周期已尝试拉取运行时列表的远端主机，防空列表触发无限 RPC 循环
  const attemptedRuntimeRefreshRef = useRef<Set<HostId>>(new Set());

  scopeHostIdRef.current = scopeHostId;

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection]);

  // 主机列表变化时清理失效筛选/作用域
  useEffect(() => {
    if (!hostsLoaded) return;
    if (
      fedHostFilter !== "all" &&
      fedHostFilter !== LOCAL_HOST_ID &&
      !hosts.some((h) => h.id === fedHostFilter)
    ) {
      setFedHostFilter("all");
    }
    if (scopeHostId !== LOCAL_HOST_ID && !hosts.some((h) => h.id === scopeHostId)) {
      handleSelectScopeHost(LOCAL_HOST_ID);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hostsLoaded, hosts, fedHostFilter, scopeHostId]);

  const isScopeHostOnline = useMemo(() => {
    if (scopeHostId === LOCAL_HOST_ID) return true;
    const st = statuses[scopeHostId] ?? makeDisconnectedHostStatus(scopeHostId);
    return st.phase === "connected";
  }, [scopeHostId, statuses]);

  // 切换单主机作用域时立即递增代际并清空上一台主机的度量、告警及表单草稿
  const handleSelectScopeHost = useCallback((nextHostId: HostId) => {
    if (nextHostId === scopeHostIdRef.current) return;
    hostScopeGenRef.current += 1;
    scopeHostIdRef.current = nextHostId;
    setScopeHostId(nextHostId);
    setMetricsFlowId("all");
    setMetrics(null);
    setLoadingMetrics(false);
    setChannels([]);
    setImAccounts([]);
    setImPlugins([]);
    setImRooms([]);
    setImContacts([]);
    setSelectedChId(null);
    setChName("");
    setChAccountId("");
    setChTargetId("");
    setChTargetLabel("");
    setChEnabled(true);
    setChEvents(["approval", "failed", "completed"]);
    setSavingCh(false);
    setTestingChId(null);
  }, []);

  // 选中远端主机中途掉线时立即递增代际并清空单主机缓存与表单操作态
  useEffect(() => {
    if (scopeHostId === LOCAL_HOST_ID) return;
    if (!isScopeHostOnline) {
      hostScopeGenRef.current += 1;
      attemptedRuntimeRefreshRef.current.delete(scopeHostId);
      setMetrics(null);
      setLoadingMetrics(false);
      setChannels([]);
      setImAccounts([]);
      setImPlugins([]);
      setImRooms([]);
      setImContacts([]);
      setSelectedChId(null);
      setChName("");
      setChAccountId("");
      setChTargetId("");
      setChTargetLabel("");
      setSavingCh(false);
      setTestingChId(null);
      return;
    }
    if (!attemptedRuntimeRefreshRef.current.has(scopeHostId)) {
      attemptedRuntimeRefreshRef.current.add(scopeHostId);
      void refreshHostRuntimes(scopeHostId).catch(() => {});
    }
  }, [scopeHostId, isScopeHostOnline]);

  const getHostRuntimesSafe = useCallback(
    (hostId: HostId): RuntimeView[] => {
      if (hostId === LOCAL_HOST_ID) return runtimeConfigs;
      return runtimeConfigsByHost[hostId] ?? [];
    },
    [runtimeConfigs, runtimeConfigsByHost]
  );

  const scopeRuntimeConfigs = useMemo(
    () => getHostRuntimesSafe(scopeHostId),
    [getHostRuntimesSafe, scopeHostId]
  );

  const loadFederatedMeta = useCallback(async () => {
    try {
      const [wsRes, flowRes] = await Promise.all([
        api.federated.listWorkspaces(),
        api.federated.listFlows(),
      ]);
      hasLoadedFedMetaRef.current = true;
      setFedWorkspaces(wsRes.items);
      setFedFlows(flowRes.items);
    } catch {
      // 忽略辅信息加载失败，主面板自带错误提示
    }
  }, []);

  useEffect(() => {
    void loadFederatedMeta();
  }, [loadFederatedMeta]);

  useEffect(() => {
    if (hasLoadedFedMetaRef.current) return;
    setFedWorkspaces(workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [workspaces]);

  useEffect(() => {
    if (hasLoadedFedMetaRef.current) return;
    setFedFlows(flowOverviews.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [flowOverviews]);

  const loadHealth = useCallback(async () => {
    const seq = ++healthReqSeqRef.current;
    setLoadingHealth(true);
    try {
      const res = await api.federated.watchdogHealth();
      if (seq !== healthReqSeqRef.current) return;
      setHealthEntries(res.items);
      setHealthErrors(res.host_errors);
    } catch (e) {
      if (seq !== healthReqSeqRef.current) return;
      toast.err(`刷新跨机健康状态失败：${String(e)}`);
    } finally {
      if (seq === healthReqSeqRef.current) {
        setLoadingHealth(false);
      }
    }
  }, []);

  const loadWorktrees = useCallback(async () => {
    const seq = ++wtReqSeqRef.current;
    setLoadingWt(true);
    try {
      const [wtRes, wsRes] = await Promise.all([
        api.federated.listWorktrees(),
        api.federated.listWorkspaces(),
      ]);
      if (seq !== wtReqSeqRef.current) return;
      hasLoadedFedMetaRef.current = true;
      setWtEntries(wtRes.items);
      setFedWorkspaces(wsRes.items);
      const errMap = new Map<HostId, string>();
      for (const e of [...wtRes.host_errors, ...wsRes.host_errors]) {
        if (!errMap.has(e.host_id)) errMap.set(e.host_id, e.error);
      }
      setWtErrors(Array.from(errMap.entries()).map(([host_id, error]) => ({ host_id, error })));
      const mainWt = wtRes.items.find((e) => e.item.is_main)?.item;
      if (mainWt?.branch && mainWt.branch !== "(detached)") {
        setMergeTargetBranch((prev) => (prev === "main" ? mainWt.branch : prev));
      }
    } catch (e) {
      if (seq !== wtReqSeqRef.current) return;
      toast.err(`扫描跨机 Git Worktree 失败：${String(e)}`);
    } finally {
      if (seq === wtReqSeqRef.current) {
        setLoadingWt(false);
      }
    }
  }, []);

  const loadMetrics = useCallback(async (fid: string) => {
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    if (targetHostId !== LOCAL_HOST_ID && getHostStatus(targetHostId).phase !== "connected") {
      return;
    }
    const seq = ++metricsReqSeqRef.current;
    setLoadingMetrics(true);
    try {
      const res = await api
        .forHost(targetHostId)
        .getMetricsSummary(fid === "all" ? null : fid);
      if (
        scopeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        metricsReqSeqRef.current !== seq
      ) {
        return;
      }
      setMetrics(res);
    } catch (e) {
      if (
        scopeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        metricsReqSeqRef.current !== seq
      ) {
        return;
      }
      toast.err(`加载工程度量失败：${String(e)}`);
    } finally {
      if (
        scopeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        metricsReqSeqRef.current === seq
      ) {
        setLoadingMetrics(false);
      }
    }
  }, []);

  const loadChannels = useCallback(async () => {
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    if (targetHostId !== LOCAL_HOST_ID && getHostStatus(targetHostId).phase !== "connected") {
      return;
    }
    const seq = ++channelsReqSeqRef.current;
    try {
      const hostApi = api.forHost(targetHostId);
      const [list, accounts, plugins, rooms] = await Promise.all([
        hostApi.listNotificationChannels(),
        hostApi.listChannelAccounts(),
        hostApi.listChannelPlugins(),
        hostApi.listRooms(false).catch(() => []),
      ]);
      if (
        scopeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        channelsReqSeqRef.current !== seq
      ) {
        return;
      }
      setChannels(list);
      setImAccounts(accounts);
      setImPlugins(plugins);
      setImRooms(rooms);
    } catch (e) {
      if (
        scopeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        channelsReqSeqRef.current === seq
      ) {
        toast.err(`加载 IM 告警通知失败：${String(e)}`);
      }
    }
  }, []);

  // 选中某个全局 IM 账号时拉取已知群聊与联系人供快捷选择目标
  useEffect(() => {
    if (section !== "notifications" || !chAccountId || !isScopeHostOnline) {
      setImContacts([]);
      return;
    }
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const seq = ++contactsReqSeqRef.current;
    void api
      .forHost(targetHostId)
      .listChannelContacts(chAccountId, 50)
      .then((list) => {
        if (
          scopeHostIdRef.current === targetHostId &&
          hostScopeGenRef.current === scopeGen &&
          contactsReqSeqRef.current === seq
        ) {
          setImContacts(list);
        }
      })
      .catch(() => {
        if (
          scopeHostIdRef.current === targetHostId &&
          hostScopeGenRef.current === scopeGen &&
          contactsReqSeqRef.current === seq
        ) {
          setImContacts([]);
        }
      });
  }, [section, chAccountId, scopeHostId, isScopeHostOnline]);

  useEffect(() => {
    if (section === "health") {
      void loadHealth();
      const timer = window.setInterval(() => void loadHealth(), 5000);
      const unlistenFlow = subscribeHostEvent("zeroflow://flow-updated", () => {
        void loadHealth();
      });
      const unlistenStatus = subscribeHostEvent("zeroflow://host-status", () => {
        void loadHealth();
      });
      return () => {
        window.clearInterval(timer);
        unlistenFlow();
        unlistenStatus();
      };
    }
    if (section === "worktrees") {
      void loadWorktrees();
      const unlistenStatus = subscribeHostEvent("zeroflow://host-status", () => {
        void loadWorktrees();
      });
      return () => {
        unlistenStatus();
      };
    }
    if (section === "metrics" && isScopeHostOnline) {
      void loadMetrics(metricsFlowId);
      void loadFederatedMeta();
    }
    if (section === "audit" && isScopeHostOnline) {
      void loadFederatedMeta();
    }
    if (section === "notifications" && isScopeHostOnline) {
      void loadChannels();
    }
  }, [
    section,
    scopeHostId,
    isScopeHostOnline,
    metricsFlowId,
    loadHealth,
    loadWorktrees,
    loadMetrics,
    loadChannels,
    loadFederatedMeta,
  ]);

  const workspaceNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const entry of fedWorkspaces) {
      map.set(makeWsKey(entry.host_id, entry.item.id), entry.item.name);
    }
    return map;
  }, [fedWorkspaces]);

  const scopedHostWorkspaces = useMemo(
    () => fedWorkspaces.filter((e) => e.host_id === scopeHostId).map((e) => e.item),
    [fedWorkspaces, scopeHostId]
  );

  const scopedHostFlows = useMemo(
    () => fedFlows.filter((e) => e.host_id === scopeHostId).map((e) => e.item),
    [fedFlows, scopeHostId]
  );

  const fedHostFilterOptions = useMemo(
    () => [
      { value: "all", label: `全部主机 (${hosts.length + 1})` },
      { value: LOCAL_HOST_ID, label: "本机" },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
        };
      }),
    ],
    [hosts, statuses]
  );

  const scopeHostOptions = useMemo(
    () => [
      { value: LOCAL_HOST_ID, label: "本机" },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
        };
      }),
    ],
    [hosts, statuses]
  );

  const filteredHealthEntries = useMemo(
    () =>
      healthEntries.filter(
        (entry) => fedHostFilter === "all" || entry.host_id === fedHostFilter
      ),
    [healthEntries, fedHostFilter]
  );

  const visibleHealthErrors = useMemo(
    () =>
      fedHostFilter === "all"
        ? healthErrors
        : healthErrors.filter((e) => e.host_id === fedHostFilter),
    [healthErrors, fedHostFilter]
  );

  const wtFilterWorkspaces = useMemo(
    () =>
      fedWorkspaces.filter(
        (entry) => fedHostFilter === "all" || entry.host_id === fedHostFilter
      ),
    [fedWorkspaces, fedHostFilter]
  );

  useEffect(() => {
    if (
      wtWsFilter !== "all" &&
      !wtFilterWorkspaces.some((e) => makeWsKey(e.host_id, e.item.id) === wtWsFilter)
    ) {
      setWtWsFilter("all");
    }
  }, [wtFilterWorkspaces, wtWsFilter]);

  const filteredWtEntries = useMemo(
    () =>
      wtEntries.filter((entry) => {
        if (fedHostFilter !== "all" && entry.host_id !== fedHostFilter) return false;
        if (
          wtWsFilter !== "all" &&
          makeWsKey(entry.host_id, entry.item.workspace_id) !== wtWsFilter
        ) {
          return false;
        }
        return true;
      }),
    [wtEntries, fedHostFilter, wtWsFilter]
  );

  const visibleWtErrors = useMemo(
    () =>
      fedHostFilter === "all"
        ? wtErrors
        : wtErrors.filter((e) => e.host_id === fedHostFilter),
    [wtErrors, fedHostFilter]
  );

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
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setSavingCh(true);
    try {
      const saved = await api.forHost(targetHostId).saveNotificationChannel({
        id: selectedChId,
        name: chName.trim(),
        kind: "im_channel",
        channel_account_id: chAccountId.trim(),
        target_id: chTargetId.trim(),
        target_label: chTargetLabel.trim() || null,
        enabled: chEnabled,
        events: chEvents,
      });
      if (scopeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      await loadChannels();
      setSelectedChId(saved.id);
      toast.ok(`已保存 IM 告警规则「${saved.name}」`);
    } catch (e) {
      if (scopeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`保存告警规则失败：${String(e)}`);
      }
    } finally {
      if (scopeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setSavingCh(false);
      }
    }
  };

  const handleTestChannel = async (id: string) => {
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setTestingChId(id);
    try {
      const res = await api.forHost(targetHostId).testNotificationChannel(id);
      if (scopeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      if (res.ok) toast.ok(res.message);
      else toast.err(res.message);
    } catch (e) {
      if (scopeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`测试发送失败：${String(e)}`);
      }
    } finally {
      if (scopeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setTestingChId(null);
      }
    }
  };

  const handleDeleteChannel = async (id: string) => {
    const targetHostId = scopeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    try {
      await api.forHost(targetHostId).deleteNotificationChannel(id);
      if (scopeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      await loadChannels();
      selectChannelForEdit(null);
      toast.info("已删除 IM 告警规则");
    } catch (e) {
      if (scopeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`删除告警规则失败：${String(e)}`);
      }
    }
  };

  const handleMergeWorktree = async (entry: HostTagged<WorktreeInfo>) => {
    const wt = entry.item;
    const wtKey = `${entry.host_id}::${wt.path}`;
    setBusyWtKey(wtKey);
    try {
      const res = await api
        .forHost(entry.host_id)
        .mergeWorktree(wt.workspace_id, wt.path, mergeTargetBranch || "main");
      if (res.merged) {
        toast.ok(res.message);
      } else {
        toast.warn(
          `${res.message}${res.conflict_files.length > 0 ? `（冲突文件: ${res.conflict_files.join(", ")}）` : ""}`
        );
      }
      await loadWorktrees();
    } catch (e) {
      toast.err(`合入分支失败：${String(e)}`);
    } finally {
      setBusyWtKey((prev) => (prev === wtKey ? null : prev));
    }
  };

  const handleRemoveWorktree = async (entry: HostTagged<WorktreeInfo>, force = false) => {
    const wt = entry.item;
    const wtKey = `${entry.host_id}::${wt.path}`;
    setBusyWtKey(wtKey);
    try {
      await api.forHost(entry.host_id).removeWorktree(wt.workspace_id, wt.path, force);
      toast.ok(`已清理 Worktree：${wt.branch || wt.path}`);
      await loadWorktrees();
    } catch (e) {
      toast.err(`清理 Worktree 失败：${String(e)}`);
    } finally {
      setBusyWtKey((prev) => (prev === wtKey ? null : prev));
    }
  };

  const maxRuntimeRuns = useMemo(
    () => Math.max(1, ...(metrics?.by_runtime.map((r) => r.runs) ?? [1])),
    [metrics]
  );

  const hasEstimatedTokens = useMemo(
    () => Boolean(metrics?.recent.some((r) => r.tokens_estimated)),
    [metrics]
  );

  const estimatedRuntimeKeys = useMemo(() => {
    const set = new Set<string>();
    for (const r of metrics?.recent ?? []) {
      if (r.tokens_estimated) {
        set.add(`${r.runtime_id}::${r.model_id ?? "default"}`);
      }
    }
    return set;
  }, [metrics]);

  const enabledChannelsCount = channels.filter((c) => c.enabled).length;

  const opsNavItems = [
    {
      value: "health" as const,
      label: "运行健康",
      icon: <Activity size={14} strokeWidth={1.5} />,
      count: filteredHealthEntries.length > 0 ? String(filteredHealthEntries.length) : undefined,
    },
    {
      value: "worktrees" as const,
      label: "Worktree",
      icon: <GitBranch size={14} strokeWidth={1.5} />,
    },
    {
      value: "metrics" as const,
      label: "工程度量",
      icon: <BarChart3 size={14} strokeWidth={1.5} />,
    },
    {
      value: "audit" as const,
      label: "审计与演化",
      icon: <ShieldAlert size={14} strokeWidth={1.5} />,
    },
    {
      value: "notifications" as const,
      label: "IM 告警通知",
      icon: <Bell size={14} strokeWidth={1.5} />,
      count: enabledChannelsCount > 0 ? String(enabledChannelsCount) : undefined,
    },
  ];
  const activeOpsItem = opsNavItems.find((item) => item.value === section) ?? opsNavItems[0];

  const isSingleHostTab =
    section === "metrics" || section === "audit" || section === "notifications";

  const headerRightActions = (
    <>
      {hasRemoteHosts && (
        <div style={{ width: 156 }}>
          {isSingleHostTab ? (
            <Select
              size="sm"
              aria-label="选择目标主机"
              value={scopeHostId}
              onValueChange={handleSelectScopeHost}
              options={scopeHostOptions}
            />
          ) : (
            <Select
              size="sm"
              aria-label="筛选主机"
              value={fedHostFilter}
              onValueChange={setFedHostFilter}
              options={fedHostFilterOptions}
            />
          )}
        </div>
      )}

      {section === "health" && (
        <Button
          variant="ghost"
          size="icon"
          disabled={loadingHealth}
          title="刷新（每 5 秒自动同步）"
          aria-label="刷新"
          onClick={() => void loadHealth()}
        >
          <RefreshCw size={14} strokeWidth={1.5} className={loadingHealth ? "zf-spin" : ""} />
        </Button>
      )}

      {section === "worktrees" && (
        <>
          <div style={{ width: 168 }}>
            <Select
              size="sm"
              aria-label="筛选项目"
              value={wtWsFilter}
              onChange={(e) => setWtWsFilter(e.target.value)}
            >
              <option value="all">全部项目 ({wtFilterWorkspaces.length})</option>
              {wtFilterWorkspaces.map((entry) => {
                const key = makeWsKey(entry.host_id, entry.item.id);
                const hostSuffix =
                  hasRemoteHosts && fedHostFilter === "all"
                    ? ` · ${resolveHostDisplayName(entry.host_id, hosts)}`
                    : "";
                return (
                  <option key={key} value={key}>
                    {entry.item.name}
                    {hostSuffix}
                  </option>
                );
              })}
            </Select>
          </div>
          <div style={{ width: 112 }}>
            <Input
              value={mergeTargetBranch}
              onChange={(e) => setMergeTargetBranch(e.target.value)}
              placeholder="目标分支"
              style={{ height: 28, fontSize: "var(--zf-text-xs)" }}
            />
          </div>
          <Button
            variant="ghost"
            size="icon"
            disabled={loadingWt}
            title="扫描跨机 Worktree"
            aria-label="扫描"
            onClick={() => void loadWorktrees()}
          >
            <RefreshCw size={14} strokeWidth={1.5} className={loadingWt ? "zf-spin" : ""} />
          </Button>
        </>
      )}

      {section === "metrics" && (
        <>
          <div style={{ width: 220 }}>
            <Select
              size="sm"
              aria-label="筛选流程"
              disabled={!isScopeHostOnline}
              value={metricsFlowId}
              onChange={(e) => setMetricsFlowId(e.target.value)}
            >
              <option value="all">全部项目聚合</option>
              {scopedHostFlows.map((o) => (
                <option key={o.flow.flow_id} value={o.flow.flow_id}>
                  {o.workspace_name} · {o.flow.workflow_name}
                </option>
              ))}
            </Select>
          </div>
          <Button
            variant="ghost"
            size="icon"
            disabled={loadingMetrics || !isScopeHostOnline}
            title="刷新度量"
            aria-label="刷新"
            onClick={() => void loadMetrics(metricsFlowId)}
          >
            <RefreshCw size={14} strokeWidth={1.5} className={loadingMetrics ? "zf-spin" : ""} />
          </Button>
        </>
      )}

      {section === "notifications" && isScopeHostOnline && selectedChId !== null && (
        <Button variant="secondary" size="sm" onClick={() => selectChannelForEdit(null)}>
          <Plus size={13} strokeWidth={1.5} /> 新建告警规则
        </Button>
      )}
    </>
  );

  return (
    <Sheet className="zf-rail-sheet" ariaLabel="运维与度量">
      <aside className="zf-view-rail" aria-label="运维与度量分类">
        <div
          className="zf-view-rail-head"
          data-tauri-drag-region
          onMouseDown={dragHandlers.onMouseDown}
        >
          {leadingSlot}
          <span className="zf-view-rail-title">运维与度量</span>
        </div>
        <div className="zf-view-rail-body">
          <Tabs<OpsSection>
            orientation="vertical"
            ariaLabel="运维与度量分类"
            value={section}
            onChange={setSection}
            items={opsNavItems}
          />
        </div>
      </aside>

      <div className="zf-rail-main">
        <SheetHeader
          reserveWindowControls
          title={activeOpsItem.label}
          right={headerRightActions}
        />

        <div
          className={`zf-rail-content zf-ops-root ${
            section === "notifications" ? "is-full-bleed" : ""
          }`.trim()}
        >
          {/* Tab 1: 运行健康（跨机联邦） */}
          {section === "health" && (
            <div className="zf-ops-list-stream">
              <FederatedErrorsBanner
                hostErrors={visibleHealthErrors}
                retrying={loadingHealth}
                onRetry={() => void loadHealth()}
              />
              {filteredHealthEntries.length === 0 ? (
                <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
                  <EmptyState
                    icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                    title="暂无异常节点"
                    description="所有运行中的工作流状态正常。"
                  />
                </Card>
              ) : (
                filteredHealthEntries.map((entry) => {
                  const item = entry.item;
                  const prof = AUTONOMY_LABELS[item.autonomy_profile] ?? AUTONOMY_LABELS.standard;
                  const itemRuntimes = getHostRuntimesSafe(entry.host_id);
                  const rtName = resolveRuntimeDisplayName(itemRuntimes, item.runtime_id);
                  const modelInfo = item.model_id
                    ? resolveModelDisplayInfo(itemRuntimes, item.runtime_id, item.model_id)
                    : null;
                  const rtTooltip =
                    rtName !== item.runtime_id
                      ? `${rtName} (${item.runtime_id})`
                      : item.runtime_id;
                  const fullTooltip = modelInfo
                    ? `${rtTooltip} · ${modelInfo.tooltip}`
                    : rtTooltip;
                  return (
                    <Card
                      key={`${entry.host_id}::${item.flow_id}::${item.node_key}`}
                      padding="none"
                      className="zf-ops-health-card"
                    >
                      <div className="zf-ops-health-head">
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            flexWrap: "wrap",
                            minWidth: 0,
                          }}
                        >
                          <StatusBadge status={item.status} />
                          <HostSourceBadge hostId={entry.host_id} />
                          <strong>{item.node_title}</strong>
                          <code className="zf-inline-code">{item.node_key}</code>
                          <Badge variant={prof.variant}>
                            <Shield size={11} /> {prof.label}
                          </Badge>
                          <Badge variant="neutral" title={fullTooltip}>
                            <span
                              style={{
                                fontFamily:
                                  rtName !== item.runtime_id
                                    ? "var(--zf-font-sans)"
                                    : "var(--zf-font-mono)",
                              }}
                            >
                              {rtName}
                            </span>
                            {modelInfo && (
                              <>
                                {" · "}
                                <span
                                  style={{
                                    fontFamily: modelInfo.isFriendly
                                      ? "var(--zf-font-sans)"
                                      : "var(--zf-font-mono)",
                                  }}
                                >
                                  {modelInfo.label}
                                </span>
                              </>
                            )}
                          </Badge>
                        </div>

                        <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() =>
                              onJumpToFlowNode(
                                item.workspace_id,
                                item.flow_id,
                                item.node_key,
                                entry.host_id
                              )
                            }
                          >
                            <ArrowUpRight size={12} strokeWidth={1.5} /> 定位节点
                          </Button>
                          {["running", "expanding", "verifying"].includes(item.status) && (
                            <Button
                              variant="danger"
                              size="sm"
                              onClick={async () => {
                                try {
                                  await api
                                    .forHost(entry.host_id)
                                    .interruptNode(item.workspace_id, item.flow_id, item.node_key);
                                  toast.info(`已中止节点 ${item.node_title}`);
                                  await loadHealth();
                                } catch (e) {
                                  toast.err(`中止节点失败：${String(e)}`);
                                }
                              }}
                            >
                              <Square size={11} fill="currentColor" /> 中止
                            </Button>
                          )}
                          {["interrupted", "failed", "blocked"].includes(item.status) && (
                            <Button
                              variant="primary"
                              size="sm"
                              onClick={async () => {
                                try {
                                  await api
                                    .forHost(entry.host_id)
                                    .recoverFlow(item.workspace_id, item.flow_id);
                                  toast.ok(`已对 ${item.flow_id} 执行断点恢复`);
                                  await loadHealth();
                                } catch (e) {
                                  toast.err(`恢复断点失败：${String(e)}`);
                                }
                              }}
                            >
                              <RotateCcw size={12} strokeWidth={1.5} /> 恢复
                            </Button>
                          )}
                        </div>
                      </div>

                      <div className="zf-ops-health-meta">
                        <span>
                          {item.workspace_name} · {item.workflow_name}
                        </span>
                        <span className="zf-mono zf-tabular">
                          第 {item.attempts} 次 · 返工 {item.rework_count} ·{" "}
                          {["running", "expanding", "verifying", "waiting_children"].includes(
                            item.status
                          )
                            ? "已运行"
                            : "耗时"}{" "}
                          {formatDurationSec(item.elapsed_secs)}
                        </span>
                      </div>
                    </Card>
                  );
                })
              )}
            </div>
          )}

          {/* Tab 2: Worktree 池（跨机联邦） */}
          {section === "worktrees" && (
            <div className="zf-ops-list-stream">
              <FederatedErrorsBanner
                hostErrors={visibleWtErrors}
                retrying={loadingWt}
                onRetry={() => void loadWorktrees()}
              />
              {filteredWtEntries.length === 0 ? (
                <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
                  <EmptyState
                    icon={<GitBranch size={20} strokeWidth={1.5} />}
                    title="暂无隔离 Worktree"
                    description="并行任务开启隔离模式后会在此列出。"
                  />
                </Card>
              ) : (
                filteredWtEntries.map((entry) => {
                  const wt = entry.item;
                  const wtKey = `${entry.host_id}::${wt.path}`;
                  const wsName =
                    workspaceNameMap.get(makeWsKey(entry.host_id, wt.workspace_id)) ??
                    wt.workspace_id;
                  return (
                    <Card
                      key={`${entry.host_id}::${wt.workspace_id}::${wt.path}`}
                      padding="none"
                      className="zf-ops-wt-card"
                    >
                      <div className="zf-ops-health-head">
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            flexWrap: "wrap",
                            minWidth: 0,
                          }}
                        >
                          <HostSourceBadge hostId={entry.host_id} />
                          <Badge
                            variant={
                              wt.is_main ? "accent" : wt.is_zeroflow ? "dynamic" : "neutral"
                            }
                          >
                            {wt.is_main ? "主工作区" : wt.is_zeroflow ? "隔离区" : "外部"}
                          </Badge>
                          <strong className="zf-mono">{wt.branch || "(detached)"}</strong>
                          <code className="zf-inline-code">{wt.head_oid}</code>
                          <span className="zf-text-2xs zf-text-muted">{wsName}</span>
                          {wt.ahead_commits > 0 && (
                            <Badge variant="ok" mono>
                              +{wt.ahead_commits}
                            </Badge>
                          )}
                          {wt.dirty_files_count > 0 && (
                            <Badge variant="warn" mono>
                              {wt.dirty_files_count} 未提交
                            </Badge>
                          )}
                          {wt.has_conflict && (
                            <Badge variant="err">
                              <AlertTriangle size={11} /> 冲突
                            </Badge>
                          )}
                        </div>

                        {!wt.is_main && (
                          <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                            {wt.flow_id && (
                              <Button
                                variant="ghost"
                                size="sm"
                                onClick={() =>
                                  onJumpToFlowNode(
                                    wt.workspace_id,
                                    wt.flow_id!,
                                    undefined,
                                    entry.host_id
                                  )
                                }
                              >
                                <ArrowUpRight size={12} strokeWidth={1.5} /> 查看
                              </Button>
                            )}
                            <Button
                              variant="secondary"
                              size="sm"
                              disabled={busyWtKey === wtKey}
                              onClick={() => void handleMergeWorktree(entry)}
                            >
                              <GitMerge size={12} strokeWidth={1.5} /> 合入{" "}
                              {mergeTargetBranch || "main"}
                            </Button>
                            <Button
                              variant="danger"
                              size="sm"
                              disabled={busyWtKey === wtKey}
                              onClick={() =>
                                void handleRemoveWorktree(entry, wt.dirty_files_count > 0)
                              }
                            >
                              <Trash2 size={12} strokeWidth={1.5} />{" "}
                              {wt.dirty_files_count > 0 ? "强制清理" : "释放"}
                            </Button>
                          </div>
                        )}
                      </div>

                      <div className="zf-mono zf-text-2xs zf-text-muted">{wt.path}</div>

                      {wt.dirty_preview.length > 0 && (
                        <pre className="zf-ops-dirty-pre">{wt.dirty_preview.join("\n")}</pre>
                      )}
                    </Card>
                  );
                })
              )}
            </div>
          )}

          {/* Tab 3: 工程度量与成本（单主机作用域） */}
          {section === "metrics" &&
            (!isScopeHostOnline ? (
              <RemoteHostOfflineState hostId={scopeHostId} resourceLabel="工程度量" />
            ) : (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: "var(--zf-gap)",
                  flex: 1,
                  minHeight: 0,
                  overflowY: "auto",
                }}
              >
                {metrics && (
                  <>
                    <Card padding="none" radius="lg" className="zf-telemetry-strip">
                      <div className="zf-telemetry-cell">
                        <span className="zf-tower-kpi-label">一次通过率</span>
                        <div className="zf-tower-kpi-row">
                          <strong
                            className="zf-tower-kpi-val zf-tabular"
                            style={{ color: "var(--zf-ok-fg)" }}
                          >
                            {metrics.first_pass_rate.toFixed(1)}%
                          </strong>
                          <span className="zf-tower-kpi-sub zf-tabular">
                            {metrics.total_runs} 次执行 · {metrics.failed_runs} 失败
                          </span>
                        </div>
                      </div>

                      <div className="zf-telemetry-cell">
                        <span className="zf-tower-kpi-label">平均节点耗时</span>
                        <div className="zf-tower-kpi-row">
                          <strong className="zf-tower-kpi-val zf-tabular">
                            {formatDurationMs(metrics.avg_node_duration_ms)}
                          </strong>
                          <span className="zf-tower-kpi-sub zf-tabular">
                            总耗时 {formatDurationMs(metrics.total_duration_ms)}
                          </span>
                        </div>
                      </div>

                      <div className="zf-telemetry-cell">
                        <span className="zf-tower-kpi-label">重试 / 返工</span>
                        <div className="zf-tower-kpi-row">
                          <strong className="zf-tower-kpi-val zf-tabular">
                            {metrics.total_retries} / {metrics.total_reworks}
                          </strong>
                          <span className="zf-tower-kpi-sub zf-tabular">
                            降级 {metrics.total_fallbacks} 次
                          </span>
                        </div>
                      </div>

                      <div className="zf-telemetry-cell">
                        <span className="zf-tower-kpi-label">估算成本</span>
                        <div className="zf-tower-kpi-row">
                          <strong className="zf-tower-kpi-val zf-tabular">
                            ${metrics.total_estimated_cost_usd.toFixed(3)}
                          </strong>
                          <span className="zf-tower-kpi-sub zf-tabular">
                            输入 {formatTokens(metrics.total_input_tokens)} · 输出{" "}
                            {formatTokens(metrics.total_output_tokens)}
                            {hasEstimatedTokens && (
                              <span
                                style={{ color: "var(--zf-text-muted)", marginLeft: 4 }}
                                title="部分或全部运行时未上报真实 Token 用量，当前数值按文本长度粗略估算"
                              >
                                （含估算）
                              </span>
                            )}
                          </span>
                        </div>
                      </div>
                    </Card>

                    <div className="zf-ops-metrics-grid">
                      <Panel>
                        <PanelHeader
                          title="运行时与模型分布"
                          icon={<BarChart3 size={14} strokeWidth={1.5} />}
                        />
                        <PanelBody style={{ gap: 8 }}>
                          {metrics.by_runtime.length === 0 ? (
                            <div className="zf-text-xs zf-text-muted">暂无记录</div>
                          ) : (
                            metrics.by_runtime.map((b, idx) => {
                              const pct = Math.max(8, Math.round((b.runs / maxRuntimeRuns) * 100));
                              const isLead = idx === 0 || b.runs === maxRuntimeRuns;
                              const rtLabel = resolveRuntimeDisplayName(
                                scopeRuntimeConfigs,
                                b.runtime_id
                              );
                              const modelInfo = resolveModelDisplayInfo(
                                scopeRuntimeConfigs,
                                b.runtime_id,
                                b.model_id
                              );
                              const rtFriendly = rtLabel !== b.runtime_id;
                              const rtTip = rtFriendly
                                ? `${rtLabel} (${b.runtime_id})`
                                : b.runtime_id;
                              return (
                                <div
                                  key={`${b.runtime_id}:${b.model_id}`}
                                  className="zf-ops-dist-row"
                                >
                                  <div className="zf-ops-dist-head">
                                    <span
                                      className="zf-text-xs"
                                      title={`${rtTip} · ${modelInfo.tooltip}`}
                                    >
                                      <span
                                        style={{
                                          fontFamily: rtFriendly
                                            ? "var(--zf-font-sans)"
                                            : "var(--zf-font-mono)",
                                        }}
                                      >
                                        {rtLabel}
                                      </span>
                                      {" · "}
                                      <strong
                                        style={{
                                          fontFamily: modelInfo.isFriendly
                                            ? "var(--zf-font-sans)"
                                            : "var(--zf-font-mono)",
                                          fontWeight: 500,
                                        }}
                                      >
                                        {modelInfo.label}
                                      </strong>
                                    </span>
                                    <span className="zf-mono zf-text-2xs zf-text-muted zf-tabular">
                                      {b.runs} 次 · {formatTokens(b.total_tokens)} tok · $
                                      {b.estimated_cost_usd.toFixed(3)}
                                      {estimatedRuntimeKeys.has(
                                        `${b.runtime_id}::${b.model_id}`
                                      ) && (
                                        <span
                                          style={{ color: "var(--zf-text-muted)" }}
                                          title="该运行时未上报真实 Token 用量，当前数值按文本长度粗略估算"
                                        >
                                          {" "}
                                          · 估算
                                        </span>
                                      )}
                                    </span>
                                  </div>
                                  <div className="zf-ops-bar-track">
                                    <div
                                      className={`zf-ops-bar-fill ${
                                        isLead ? "is-accent" : "is-muted-bar"
                                      }`}
                                      style={{ width: `${pct}%` }}
                                    />
                                  </div>
                                </div>
                              );
                            })
                          )}
                        </PanelBody>
                      </Panel>

                      <Panel>
                        <PanelHeader
                          title="节点耗时排行"
                          icon={<Clock size={14} strokeWidth={1.5} />}
                        />
                        <PanelBody style={{ gap: 6 }}>
                          {metrics.by_node.length === 0 ? (
                            <div className="zf-text-xs zf-text-muted">暂无记录</div>
                          ) : (
                            metrics.by_node.slice(0, 8).map((n) => (
                              <div key={n.node_key} className="zf-ops-node-row">
                                <code className="zf-inline-code">{n.node_key}</code>
                                <span className="zf-mono zf-text-2xs zf-text-muted zf-tabular">
                                  均耗 {formatDurationMs(n.avg_duration_ms)} · {n.runs} 次
                                  {n.total_retries > 0 ? ` · 重试 ${n.total_retries}` : ""}
                                  {n.failures > 0 ? ` · 失败 ${n.failures}` : ""}
                                </span>
                              </div>
                            ))
                          )}
                        </PanelBody>
                      </Panel>
                    </div>
                  </>
                )}
              </div>
            ))}

          {/* Tab 4: 审计与演化（单主机作用域） */}
          {section === "audit" &&
            (!isScopeHostOnline ? (
              <RemoteHostOfflineState hostId={scopeHostId} resourceLabel="审计与演化数据" />
            ) : (
              <OpsAuditEvolutionPane
                hostId={scopeHostId}
                workspaces={scopedHostWorkspaces}
                activeWorkspaceId={
                  scopeHostId === LOCAL_HOST_ID
                    ? activeWorkspaceId
                    : scopedHostWorkspaces[0]?.id ?? null
                }
                flowOverviews={scopedHostFlows}
                runtimeConfigs={scopeRuntimeConfigs}
              />
            ))}

          {/* Tab 5: IM 告警通知（单主机作用域） */}
          {section === "notifications" &&
            (!isScopeHostOnline ? (
              <RemoteHostOfflineState hostId={scopeHostId} resourceLabel="IM 告警通知" />
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 12,
                    padding: "10px 14px",
                    borderRadius: "var(--zf-radius-lg)",
                    border: "1px solid var(--zf-border-subtle)",
                    background: "var(--zf-bg-surface)",
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-secondary)",
                  }}
                >
                  <span>
                    通过已配置的全局 IM 渠道账号直发工作流告警与运行通知（不经过 AI 推理，零 Token 消耗）；支持直接复用已被助手绑定的 IM 账号。
                  </span>
                  {onOpenChannelSettings && scopeHostId === LOCAL_HOST_ID && (
                    <Button variant="secondary" size="sm" onClick={onOpenChannelSettings}>
                      管理全局 IM 账号
                    </Button>
                  )}
                </div>
                <div className="zf-config-split">
                  <Panel>
                    <PanelHeader
                      title="已配置 IM 告警"
                      icon={<Bell size={14} strokeWidth={1.5} />}
                    />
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
                          const accLabel = acc
                            ? acc.display_name
                            : ch.channel_account_id || "未绑定账号";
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
                            {onOpenChannelSettings && scopeHostId === LOCAL_HOST_ID && (
                              <Button variant="secondary" size="sm" onClick={onOpenChannelSettings}>
                                前往设置添加
                              </Button>
                            )}
                          </div>
                        ) : (
                          <Select
                            value={chAccountId}
                            onValueChange={setChAccountId}
                            options={imAccountOptions}
                          />
                        )}
                      </Field>

                      {knownTargetOptions.length > 0 && (
                        <Field label="选择已知会话（快捷填充）">
                          <Select
                            value={
                              knownTargetOptions.some((o) => o.value === chTargetId)
                                ? chTargetId
                                : ""
                            }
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

                      <Checkbox
                        checked={chEnabled}
                        onChange={setChEnabled}
                        label="启用此 IM 告警通知"
                      />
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
            ))}
        </div>
      </div>
    </Sheet>
  );
}

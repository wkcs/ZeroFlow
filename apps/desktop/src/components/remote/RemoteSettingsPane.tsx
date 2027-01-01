import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowUpCircle,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  KeyRound,
  Monitor,
  Pencil,
  Plug,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  Server,
  ShieldAlert,
  Square,
  Terminal,
  Trash2,
  Unplug,
} from "lucide-react";
import { api } from "../../api";
import {
  LOCAL_HOST_ID,
  canUpgradeRemoteHost,
  connectHost,
  disconnectHost,
  isConfirmActiveFlowsError,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
  reconnectHostNow,
  refreshHostInventory,
  subscribeHostEvent,
  upgradeRemoteHost,
  useHostStore,
} from "../../stores/hostStore";
import {
  type AccessScope,
  type DaemonLogsDto,
  type DaemonStatusDto,
  type HostConfigInput,
  type HostId,
  type HostKind,
  type HostRecord,
  type PairedDevice,
  type PairingSession,
  type RemoteAccessStatus,
  type RemoteProbeResult,
  type SshConfigHost,
  type WslDistroInfo,
} from "../../types";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  ListItem,
  Modal,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  SwitchRow,
  Textarea,
  toast,
} from "../ui";
import {
  HostKindIcon,
  isHostPhaseBusy,
  resolveHostPhaseTone,
} from "./HostScopeBar";

interface SshFormDraft {
  id: string | null;
  kind: "ssh" | "wsl";
  name: string;
  ssh_host: string;
  ssh_user: string;
  ssh_port: string;
  ssh_identity_file: string;
  ssh_proxy_jump: string;
  wsl_distro: string;
  wsl_user: string;
  remote_data_dir: string;
  default_workspace_path: string;
  remote_binary_path: string;
}

function emptySshDraft(kind: "ssh" | "wsl" = "ssh"): SshFormDraft {
  return {
    id: null,
    kind,
    name: "",
    ssh_host: "",
    ssh_user: "",
    ssh_port: "",
    ssh_identity_file: "",
    ssh_proxy_jump: "",
    wsl_distro: "",
    wsl_user: "",
    remote_data_dir: "",
    default_workspace_path: "",
    remote_binary_path: "",
  };
}

function hostRecordToDraft(host: HostRecord): SshFormDraft {
  return {
    id: host.id,
    kind: host.kind === "wsl" ? "wsl" : "ssh",
    name: host.name,
    ssh_host: host.ssh_host ?? "",
    ssh_user: host.ssh_user ?? "",
    ssh_port: host.ssh_port ? String(host.ssh_port) : "",
    ssh_identity_file: host.ssh_identity_file ?? "",
    ssh_proxy_jump: host.ssh_proxy_jump ?? "",
    wsl_distro: host.wsl_distro ?? "",
    wsl_user: host.wsl_user ?? "",
    remote_data_dir: host.remote_data_dir ?? "",
    default_workspace_path: host.default_workspace_path ?? "",
    remote_binary_path: host.remote_binary_path ?? "",
  };
}

function draftToHostInput(draft: SshFormDraft): HostConfigInput {
  const portText = draft.ssh_port.trim();
  const parsedPort = portText ? Number(portText) : null;
  return {
    id: draft.id,
    kind: draft.kind,
    name: draft.name.trim(),
    ssh_host: draft.kind === "ssh" ? draft.ssh_host.trim() || null : null,
    ssh_user: draft.kind === "ssh" ? draft.ssh_user.trim() || null : null,
    ssh_port:
      draft.kind === "ssh" && parsedPort !== null && Number.isFinite(parsedPort)
        ? parsedPort
        : null,
    ssh_identity_file:
      draft.kind === "ssh" ? draft.ssh_identity_file.trim() || null : null,
    ssh_proxy_jump: draft.kind === "ssh" ? draft.ssh_proxy_jump.trim() || null : null,
    wsl_distro: draft.kind === "wsl" ? draft.wsl_distro.trim() || null : null,
    wsl_user: draft.kind === "wsl" ? draft.wsl_user.trim() || null : null,
    remote_data_dir: draft.remote_data_dir.trim() || null,
    default_workspace_path: draft.default_workspace_path.trim() || null,
    remote_binary_path: draft.remote_binary_path.trim() || null,
  };
}

function formatHostKindLabel(kind: HostKind): string {
  switch (kind) {
    case "wsl":
      return "WSL";
    case "paired":
      return "配对电脑";
    case "local":
      return "本机";
    default:
      return "SSH";
  }
}

function formatHostSubtitle(host: HostRecord): string {
  if (host.kind === "wsl") {
    return `${host.wsl_user ? `${host.wsl_user}@` : ""}${host.wsl_distro ?? host.id}`;
  }
  if (host.kind === "paired") {
    return (
      host.last_reachable_addr ??
      host.pair_url ??
      host.pair_addrs[0] ??
      host.pair_instance_id ??
      host.id
    );
  }
  const port = host.ssh_port && host.ssh_port !== 22 ? `:${host.ssh_port}` : "";
  return `${host.ssh_user ? `${host.ssh_user}@` : ""}${host.ssh_host ?? host.id}${port}`;
}

function formatUptime(secs?: number | null): string {
  if (secs === null || secs === undefined || !Number.isFinite(secs) || secs < 0) return "-";
  const total = Math.floor(secs);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function formatShortFingerprint(fp?: string | null): string {
  if (!fp) return "-";
  const clean = fp.trim();
  if (clean.length <= 16) return clean;
  return `${clean.slice(0, 8)}…${clean.slice(-8)}`;
}

/** 将 8 位纯字符短码格式化为 `XXXX-XXXX`（若后端已含分隔符则原样保留）。 */
function formatShortCode(code: string): string {
  const clean = code.trim();
  if (!clean || clean.includes("-")) return clean;
  if (clean.length === 8) return `${clean.slice(0, 4)}-${clean.slice(4)}`;
  return clean;
}

function formatTimestamp(iso?: string | null): string {
  if (!iso) return "从未活跃";
  const ts = Date.parse(iso);
  if (!Number.isFinite(ts)) return iso;
  return new Date(ts).toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

function formatCountdown(expiresAt: string | null, nowMs: number): {
  expired: boolean;
  text: string;
} {
  if (!expiresAt) return { expired: true, text: "已过期" };
  const target = Date.parse(expiresAt);
  if (!Number.isFinite(target)) return { expired: true, text: "已过期" };
  const remainSecs = Math.max(0, Math.floor((target - nowMs) / 1000));
  if (remainSecs <= 0) return { expired: true, text: "已过期" };
  const mm = String(Math.floor(remainSecs / 60)).padStart(2, "0");
  const ss = String(remainSecs % 60).padStart(2, "0");
  return { expired: false, text: `${mm}:${ss}` };
}

/** 当前客户端支持的远程 RPC 协议版本（与 `zf_workbench::protocol::PROTOCOL_VERSION` 对齐）。 */
const LOCAL_PROTOCOL_VERSION = 2;

/** 校验被控端 WSS 监听端口输入（拦截空字符串避免静默转为 0）。 */
export function validateListenPort(raw: string): { ok: true; port: number } | { ok: false; error: string } {
  const text = raw.trim();
  if (!text) {
    return { ok: false, error: "请填写监听端口（0 表示系统自动分配）" };
  }
  if (!/^\d+$/.test(text)) {
    return { ok: false, error: "监听端口须为 0–65535 之间的整数" };
  }
  const parsed = Number(text);
  if (!Number.isInteger(parsed) || parsed < 0 || parsed > 65535) {
    return { ok: false, error: "监听端口须为 0–65535 之间的整数" };
  }
  return { ok: true, port: parsed };
}

/**
 * 「设置 → 远程与主机」双卡片管理中心：
 * - 卡片 1：远程主机管理（SSH / WSL / 配对电脑添加、连接、升级回滚、Daemon 状态与日志、自动发现导入）；
 * - 卡片 2：本机远程被控与配对中心（WSS 监听开关、访问网段策略、一次性配对短码与链接、已配对设备吊销与身份重置）。
 */
export function RemoteSettingsPane() {
  const { hosts, statuses, sshConfigHosts, wslDistros, wslSupported, loading, error } =
    useHostStore();

  // 卡片 1：主机列表筛选与操作态
  const [searchQuery, setSearchQuery] = useState("");
  const [busyHostId, setBusyHostId] = useState<HostId | null>(null);
  const [upgradingHostId, setUpgradingHostId] = useState<HostId | null>(null);
  const [discoveryOpen, setDiscoveryOpen] = useState(false);

  // 添加/编辑 SSH/WSL 主机弹窗
  const [sshModalOpen, setSshModalOpen] = useState(false);
  const [sshDraft, setSshDraft] = useState<SshFormDraft>(() => emptySshDraft("ssh"));
  const [testingSsh, setTestingSsh] = useState(false);
  const [savingSsh, setSavingSsh] = useState(false);
  const [probeResult, setProbeResult] = useState<RemoteProbeResult | null>(null);
  const [probeError, setProbeError] = useState<string | null>(null);

  // 粘贴配对码连接电脑弹窗
  const [pairModalOpen, setPairModalOpen] = useState(false);
  const [pairUri, setPairUri] = useState("");
  const [pairNameOverride, setPairNameOverride] = useState("");
  const [pairingAdding, setPairingAdding] = useState(false);
  const [pairAddError, setPairAddError] = useState<string | null>(null);

  // 删除主机二次确认弹窗
  const [confirmDeleteHost, setConfirmDeleteHost] = useState<HostRecord | null>(null);

  // 存在运行中工作流时的强制升级二次确认
  const [confirmForceUpgradeHost, setConfirmForceUpgradeHost] = useState<HostRecord | null>(null);

  // Daemon 状态与日志弹窗
  const [daemonHost, setDaemonHost] = useState<HostRecord | null>(null);
  const [daemonStatus, setDaemonStatus] = useState<DaemonStatusDto | null>(null);
  const [daemonLogs, setDaemonLogs] = useState<DaemonLogsDto | null>(null);
  const [daemonLoading, setDaemonLoading] = useState(false);
  const [daemonActionBusy, setDaemonActionBusy] = useState<"restart" | "stop" | null>(null);
  const [daemonError, setDaemonError] = useState<string | null>(null);
  const [confirmDaemonAction, setConfirmDaemonAction] = useState<{
    host: HostRecord;
    action: "restart" | "stop";
    activeFlows: number;
  } | null>(null);
  const daemonReqSeqRef = useRef(0);

  // 卡片 2：本机远程被控与配对中心
  const [remoteAccess, setRemoteAccess] = useState<RemoteAccessStatus | null>(null);
  const [pairedDevices, setPairedDevices] = useState<PairedDevice[]>([]);
  const [raLoading, setRaLoading] = useState(false);
  const [raSaving, setRaSaving] = useState(false);
  const [raError, setRaError] = useState<string | null>(null);

  const [raBindAddr, setRaBindAddr] = useState("0.0.0.0");
  const [raPort, setRaPort] = useState("17860");
  const [raScope, setRaScope] = useState<AccessScope>("private_and_tailscale");
  const [raAdvertisedUrl, setRaAdvertisedUrl] = useState("");

  const [pairingSession, setPairingSession] = useState<PairingSession | null>(null);
  const [creatingPairing, setCreatingPairing] = useState(false);
  const [copiedPairUri, setCopiedPairUri] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const copyTimerRef = useRef<number | null>(null);

  const [confirmRevokeDevice, setConfirmRevokeDevice] = useState<PairedDevice | null>(null);
  const [revokingDeviceId, setRevokingDeviceId] = useState<string | null>(null);
  const [confirmResetIdentity, setConfirmResetIdentity] = useState(false);
  const [resettingIdentity, setResettingIdentity] = useState(false);

  // 通过 ref 持有弹窗操作态，使二级 <Modal> 的 onClose 回调引用恒定，避免倒计时重渲染导致 modalStack 反复重注册
  const savingSshRef = useRef(savingSsh);
  savingSshRef.current = savingSsh;
  const testingSshRef = useRef(testingSsh);
  testingSshRef.current = testingSsh;
  const pairingAddingRef = useRef(pairingAdding);
  pairingAddingRef.current = pairingAdding;
  const daemonActionBusyRef = useRef(daemonActionBusy);
  daemonActionBusyRef.current = daemonActionBusy;

  const closeSshModal = useCallback(() => {
    if (!savingSshRef.current && !testingSshRef.current) {
      setSshModalOpen(false);
    }
  }, []);
  const closePairModal = useCallback(() => {
    if (!pairingAddingRef.current) {
      setPairModalOpen(false);
    }
  }, []);
  const closeDaemonModal = useCallback(() => {
    if (!daemonActionBusyRef.current) {
      daemonReqSeqRef.current += 1;
      setDaemonHost(null);
    }
  }, []);
  const closeDeleteHostModal = useCallback(() => setConfirmDeleteHost(null), []);
  const closeForceUpgradeModal = useCallback(() => setConfirmForceUpgradeHost(null), []);
  const closeDaemonConfirmModal = useCallback(() => {
    if (!daemonActionBusyRef.current) {
      setConfirmDaemonAction(null);
    }
  }, []);
  const closeRevokeDeviceModal = useCallback(() => setConfirmRevokeDevice(null), []);
  const closeResetIdentityModal = useCallback(() => setConfirmResetIdentity(false), []);

  const syncFormFromRemoteAccess = useCallback((st: RemoteAccessStatus) => {
    setRaBindAddr(st.bind_addr);
    setRaPort(String(st.port));
    setRaScope(st.access_scope);
    setRaAdvertisedUrl(st.advertised_url ?? "");
  }, []);

  const loadRemoteAccess = useCallback(async () => {
    setRaLoading(true);
    setRaError(null);
    try {
      const [statusRes, devicesRes] = await Promise.allSettled([
        api.remoteAccess.status(LOCAL_HOST_ID),
        api.remoteAccess.listDevices(LOCAL_HOST_ID),
      ]);
      const errors: string[] = [];
      if (statusRes.status === "fulfilled") {
        setRemoteAccess(statusRes.value);
        syncFormFromRemoteAccess(statusRes.value);
      } else {
        errors.push(`读取远程被控状态失败：${String(statusRes.reason)}`);
      }
      if (devicesRes.status === "fulfilled") {
        setPairedDevices(devicesRes.value);
      } else {
        // 保留原有已加载设备列表，避免错误被静默伪装为空列表
        errors.push(`读取已配对设备列表失败：${String(devicesRes.reason)}`);
      }
      if (errors.length > 0) {
        setRaError(errors.join("；"));
      }
    } finally {
      setRaLoading(false);
    }
  }, [syncFormFromRemoteAccess]);

  useEffect(() => {
    void refreshHostInventory();
    void loadRemoteAccess();
    // 另一台电脑配对、吊销或重置身份后自动刷新已配对设备表与监听状态
    return subscribeHostEvent("zeroflow://remote-access-updated", (env) => {
      if (env.host_id === LOCAL_HOST_ID) {
        void loadRemoteAccess();
      }
    });
  }, [loadRemoteAccess]);

  // 配对会话激活期间每秒刷新倒计时，过期后自动停止定时器
  useEffect(() => {
    if (!pairingSession) return;
    const expiresAtMs = Date.parse(pairingSession.expires_at);
    const initialNow = Date.now();
    setNowMs(initialNow);
    if (!Number.isFinite(expiresAtMs) || initialNow >= expiresAtMs) {
      return;
    }
    const timer = window.setInterval(() => {
      const nextNow = Date.now();
      setNowMs(nextNow);
      if (nextNow >= expiresAtMs) {
        window.clearInterval(timer);
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [pairingSession]);

  // 卸载时清理复制反馈定时器
  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const filteredHosts = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return hosts;
    return hosts.filter((h) => {
      return (
        h.name.toLowerCase().includes(q) ||
        h.id.toLowerCase().includes(q) ||
        (h.ssh_host ?? "").toLowerCase().includes(q) ||
        (h.wsl_distro ?? "").toLowerCase().includes(q) ||
        (h.last_reachable_addr ?? "").toLowerCase().includes(q)
      );
    });
  }, [hosts, searchQuery]);

  // 过滤掉已被保存的 SSH config 别名与 WSL 发行版（仅按 id / ssh_host 匹配，不用昵称误杀）
  const undiscoveredSshHosts = useMemo(() => {
    const savedKeys = new Set<string>();
    for (const h of hosts) {
      savedKeys.add(h.id.toLowerCase());
      if (h.kind === "ssh" && h.ssh_host) {
        savedKeys.add(h.ssh_host.toLowerCase());
      }
    }
    return sshConfigHosts.filter(
      (item) =>
        !savedKeys.has(`ssh:${item.alias.toLowerCase()}`) &&
        !savedKeys.has(item.alias.toLowerCase())
    );
  }, [hosts, sshConfigHosts]);

  const undiscoveredWslDistros = useMemo(() => {
    const savedDistros = new Set<string>();
    for (const h of hosts) {
      if (h.kind === "wsl" && h.wsl_distro) {
        savedDistros.add(h.wsl_distro.toLowerCase());
      }
    }
    return wslDistros.filter((d) => !savedDistros.has(d.name.toLowerCase()));
  }, [hosts, wslDistros]);

  const totalDiscovered =
    undiscoveredSshHosts.length + (wslSupported ? undiscoveredWslDistros.length : 0);

  const openCreateSshModal = () => {
    setSshDraft(emptySshDraft("ssh"));
    setProbeResult(null);
    setProbeError(null);
    setSshModalOpen(true);
  };

  const openEditHostModal = (host: HostRecord) => {
    setSshDraft(hostRecordToDraft(host));
    setProbeResult(null);
    setProbeError(null);
    setSshModalOpen(true);
  };

  const validateSshDraft = (): string | null => {
    if (!sshDraft.name.trim()) return "请填写主机显示名称";
    if (sshDraft.kind === "ssh") {
      if (!sshDraft.ssh_host.trim()) return "请填写 SSH 主机地址或别名";
      if (sshDraft.ssh_port.trim()) {
        const port = Number(sshDraft.ssh_port.trim());
        if (!Number.isInteger(port) || port < 1 || port > 65535) {
          return "SSH 端口须为 1–65535 之间的整数";
        }
      }
    } else if (!sshDraft.wsl_distro.trim()) {
      return "请填写 WSL 发行版名称";
    }
    return null;
  };

  const handleTestSsh = async () => {
    const err = validateSshDraft();
    if (err) {
      setProbeError(err);
      return;
    }
    setTestingSsh(true);
    setProbeResult(null);
    setProbeError(null);
    try {
      const res = await api.hosts.testConnection(draftToHostInput(sshDraft));
      setProbeResult(res);
      if (!res.reachable) {
        setProbeError(res.message || "远端主机不可达");
      }
    } catch (e) {
      setProbeError(String(e));
    } finally {
      setTestingSsh(false);
    }
  };

  const handleSaveAndConnectSsh = async () => {
    const err = validateSshDraft();
    if (err) {
      setProbeError(err);
      return;
    }
    setSavingSsh(true);
    setProbeError(null);
    try {
      const saved = await api.hosts.saveSsh(draftToHostInput(sshDraft));
      await refreshHostInventory();
      setSshModalOpen(false);
      toast.ok(`已保存主机「${saved.name}」，正在建立连接…`);
      setBusyHostId(saved.id);
      try {
        const st = await connectHost(saved.id);
        if (st.phase === "connected") {
          toast.ok(`已连接「${saved.name}」`);
        } else {
          toast.warn(st.message || `「${saved.name}」连接未完成`);
        }
      } catch (connErr) {
        toast.warn(`已保存，但自动连接失败：${String(connErr)}`);
      } finally {
        setBusyHostId(null);
      }
    } catch (e) {
      setProbeError(String(e));
    } finally {
      setSavingSsh(false);
    }
  };

  const handleImportSshHost = async (item: SshConfigHost) => {
    const tempId = `import:ssh:${item.alias}`;
    setBusyHostId(tempId);
    try {
      const saved = await api.hosts.saveSsh({
        kind: "ssh",
        name: item.alias,
        ssh_host: item.alias,
        ssh_user: item.user ?? null,
        ssh_port: item.port ?? null,
        ssh_identity_file: item.identity_file ?? null,
        ssh_proxy_jump: item.proxy_jump ?? null,
      });
      await refreshHostInventory();
      const st = await connectHost(saved.id);
      if (st.phase === "connected") {
        toast.ok(`已导入并连接「${saved.name}」`);
      } else {
        toast.warn(`已导入「${saved.name}」：${st.message}`);
      }
    } catch (e) {
      toast.err(`导入「${item.alias}」失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handleImportWslDistro = async (distro: WslDistroInfo) => {
    const tempId = `import:wsl:${distro.name}`;
    setBusyHostId(tempId);
    try {
      const saved = await api.hosts.saveSsh({
        kind: "wsl",
        name: distro.name,
        wsl_distro: distro.name,
      });
      await refreshHostInventory();
      const st = await connectHost(saved.id);
      if (st.phase === "connected") {
        toast.ok(`已导入并连接 WSL「${saved.name}」`);
      } else {
        toast.warn(`已导入 WSL「${saved.name}」：${st.message}`);
      }
    } catch (e) {
      toast.err(`导入 WSL「${distro.name}」失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handlePairAdd = async () => {
    const trimmed = pairUri.trim();
    if (!trimmed.startsWith("zf://pair?")) {
      setPairAddError("请粘贴以 zf://pair? 开头的有效配对链接");
      return;
    }
    setPairingAdding(true);
    setPairAddError(null);
    try {
      const record = await api.hosts.pairAdd(trimmed, pairNameOverride.trim() || null);
      await refreshHostInventory();
      setPairModalOpen(false);
      setPairUri("");
      setPairNameOverride("");
      toast.ok(`已配对主机「${record.name}」，正在连接…`);
      setBusyHostId(record.id);
      try {
        const st = await connectHost(record.id);
        if (st.phase === "connected") {
          toast.ok(`已连接「${record.name}」`);
        } else {
          toast.warn(st.message || `「${record.name}」连接未完成`);
        }
      } catch (connErr) {
        toast.warn(`配对已保存，但自动连接失败：${String(connErr)}`);
      } finally {
        setBusyHostId(null);
      }
    } catch (e) {
      setPairAddError(String(e));
    } finally {
      setPairingAdding(false);
    }
  };

  const handleToggleHostConnection = async (host: HostRecord) => {
    const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
    setBusyHostId(host.id);
    try {
      if (st.phase === "connected") {
        await disconnectHost(host.id);
        toast.ok(`已断开「${host.name}」（远端守护进程保持运行）`);
      } else if (st.phase === "error") {
        const next = await reconnectHostNow(host.id);
        if (next.phase === "connected") {
          toast.ok(`已重连「${host.name}」`);
        } else {
          toast.warn(next.message || `「${host.name}」重连未完成`);
        }
      } else {
        const next = await connectHost(host.id);
        if (next.phase === "connected") {
          toast.ok(`已连接「${host.name}」`);
        } else {
          toast.warn(next.message || `「${host.name}」连接未完成`);
        }
      }
    } catch (e) {
      toast.err(`操作失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handleDeleteHost = async () => {
    if (!confirmDeleteHost) return;
    const target = confirmDeleteHost;
    setConfirmDeleteHost(null);
    setBusyHostId(target.id);
    try {
      await api.hosts.delete(target.id);
      await refreshHostInventory();
      toast.ok(`已删除主机记录「${target.name}」`);
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handleUpgradeHost = async (host: HostRecord, force = false) => {
    setBusyHostId(host.id);
    setUpgradingHostId(host.id);
    try {
      const res = await upgradeRemoteHost(host.id, { force });
      toast.ok(
        `已升级「${host.name}」至 ${res.remote_version ?? "最新版本"}${
          res.rolled_back ? "（异常后已自动回滚）" : ""
        }`
      );
    } catch (e) {
      if (!force && isConfirmActiveFlowsError(e)) {
        setConfirmForceUpgradeHost(host);
      } else {
        toast.err(`升级「${host.name}」失败：${String(e)}`);
      }
    } finally {
      setUpgradingHostId((prev) => (prev === host.id ? null : prev));
      setBusyHostId((prev) => (prev === host.id ? null : prev));
    }
  };

  const handleRollbackHost = async (host: HostRecord) => {
    setBusyHostId(host.id);
    try {
      const res = await api.hosts.rollbackRemote(host.id);
      await refreshHostInventory();
      toast.ok(`已回滚「${host.name}」至 ${res.remote_version ?? "上一版本"}`);
    } catch (e) {
      toast.err(`回滚「${host.name}」失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const loadDaemonInspector = useCallback(async (host: HostRecord) => {
    const seq = ++daemonReqSeqRef.current;
    setDaemonLoading(true);
    setDaemonError(null);
    try {
      const [st, logs] = await Promise.all([
        api.hosts.daemonAction<DaemonStatusDto>(host.id, "status"),
        api.hosts.daemonAction<DaemonLogsDto>(host.id, "logs", { tailLines: 200 }),
      ]);
      if (seq !== daemonReqSeqRef.current) return;
      setDaemonStatus(st);
      setDaemonLogs(logs);
    } catch (e) {
      if (seq !== daemonReqSeqRef.current) return;
      setDaemonError(String(e));
    } finally {
      if (seq === daemonReqSeqRef.current) {
        setDaemonLoading(false);
      }
    }
  }, []);

  const openDaemonModal = (host: HostRecord) => {
    setDaemonHost(host);
    setDaemonStatus(statuses[host.id]?.daemon_status ?? null);
    setDaemonLogs(null);
    setDaemonError(null);
    void loadDaemonInspector(host);
  };

  const executeDaemonAction = async (
    host: HostRecord,
    action: "restart" | "stop",
    force: boolean
  ) => {
    setDaemonActionBusy(action);
    try {
      await api.hosts.daemonAction(host.id, action, { force });
      toast.ok(
        action === "restart"
          ? `已向「${host.name}」发送重启守护进程指令`
          : `已向「${host.name}」发送停止守护进程指令`
      );
      setConfirmDaemonAction(null);
      await refreshHostInventory();
      if (action === "stop") {
        // 停止守护进程后立即失效在途读取并更新本地视图，避免断连误报读取失败
        daemonReqSeqRef.current += 1;
        setDaemonStatus((prev) =>
          prev ? { ...prev, running: false, active_flows: 0, active_ptys: 0 } : prev
        );
        setDaemonError(null);
      } else if (daemonHost?.id === host.id) {
        void loadDaemonInspector(host);
      }
    } catch (e) {
      if (!force && isConfirmActiveFlowsError(e)) {
        setConfirmDaemonAction({
          host,
          action,
          activeFlows: daemonStatus?.active_flows ?? 1,
        });
      } else {
        toast.err(`${action === "restart" ? "重启" : "停止"}失败：${String(e)}`);
      }
    } finally {
      setDaemonActionBusy(null);
    }
  };

  const requestDaemonAction = (host: HostRecord, action: "restart" | "stop") => {
    const activeFlows = daemonStatus?.active_flows ?? 0;
    if (activeFlows > 0) {
      setConfirmDaemonAction({ host, action, activeFlows });
      return;
    }
    void executeDaemonAction(host, action, false);
  };

  // 卡片 2：开关本机被控监听
  const handleToggleRemoteAccess = async (enabled: boolean) => {
    setRaSaving(true);
    setRaError(null);
    try {
      const updated = await api.remoteAccess.configure({ enabled }, LOCAL_HOST_ID);
      setRemoteAccess(updated);
      syncFormFromRemoteAccess(updated);
      if (!enabled) {
        setPairingSession(null);
      }
      toast.ok(enabled ? "已开启本机远程被控监听" : "已关闭本机远程被控监听");
      try {
        const devices = await api.remoteAccess.listDevices(LOCAL_HOST_ID);
        setPairedDevices(devices);
      } catch (listErr) {
        // 保留既有设备列表并明确呈现错误，不静默吞错
        setRaError(`刷新已配对设备列表失败：${String(listErr)}`);
      }
    } catch (e) {
      setRaError(String(e));
      toast.err(`切换远程被控状态失败：${String(e)}`);
    } finally {
      setRaSaving(false);
    }
  };

  const handleSaveRemoteAccessConfig = async () => {
    const portCheck = validateListenPort(raPort);
    if (!portCheck.ok) {
      setRaError(portCheck.error);
      return;
    }
    setRaSaving(true);
    setRaError(null);
    try {
      const updated = await api.remoteAccess.configure(
        {
          bind_addr: raBindAddr.trim() || "0.0.0.0",
          port: portCheck.port,
          access_scope: raScope,
          advertised_url: raAdvertisedUrl.trim() || null,
        },
        LOCAL_HOST_ID
      );
      setRemoteAccess(updated);
      syncFormFromRemoteAccess(updated);
      toast.ok("已保存监听与访问网段配置");
    } catch (e) {
      setRaError(String(e));
      toast.err(`保存监听配置失败：${String(e)}`);
    } finally {
      setRaSaving(false);
    }
  };

  const handleCreatePairing = async () => {
    setCreatingPairing(true);
    setRaError(null);
    setCopiedPairUri(false);
    try {
      const session = await api.remoteAccess.createPairing(undefined, LOCAL_HOST_ID);
      setPairingSession(session);
      setNowMs(Date.now());
      toast.ok("已生成一次性配对码");
    } catch (e) {
      setRaError(String(e));
      toast.err(`生成配对码失败：${String(e)}`);
    } finally {
      setCreatingPairing(false);
    }
  };

  const handleCopyPairUri = async () => {
    if (!pairingSession) return;
    try {
      await navigator.clipboard.writeText(pairingSession.uri);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      setCopiedPairUri(true);
      toast.ok("已复制配对链接");
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedPairUri(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      toast.err("写入剪贴板失败，请手动选中链接复制");
    }
  };

  const handleRevokeDevice = async () => {
    if (!confirmRevokeDevice) return;
    const target = confirmRevokeDevice;
    setConfirmRevokeDevice(null);
    setRevokingDeviceId(target.device_id);
    try {
      await api.remoteAccess.revokeDevice(target.device_id, LOCAL_HOST_ID);
      toast.ok(`已吊销设备「${target.device_name}」`);
      await loadRemoteAccess();
    } catch (e) {
      toast.err(`吊销失败：${String(e)}`);
    } finally {
      setRevokingDeviceId(null);
    }
  };

  const handleResetIdentity = async () => {
    setConfirmResetIdentity(false);
    setResettingIdentity(true);
    try {
      const updated = await api.remoteAccess.resetIdentity(LOCAL_HOST_ID);
      setRemoteAccess(updated);
      syncFormFromRemoteAccess(updated);
      setPairingSession(null);
      setPairedDevices([]);
      toast.ok("已重置 TLS 身份并注销全部已配对设备");
    } catch (e) {
      toast.err(`重置 TLS 身份失败：${String(e)}`);
    } finally {
      setResettingIdentity(false);
    }
  };

  const pairingCountdown = pairingSession
    ? formatCountdown(pairingSession.expires_at, nowMs)
    : null;

  return (
    <div className="zf-remote-settings-pane">
      {/* 卡片 1：远程主机 */}
      <Panel>
        <PanelHeader
          title="远程主机"
          icon={<Server size={14} strokeWidth={1.5} />}
          actions={
            <div className="zf-remote-card-actions">
              <Button
                variant="ghost"
                size="icon"
                title="刷新主机清单"
                aria-label="刷新主机清单"
                disabled={loading}
                onClick={() => void refreshHostInventory()}
              >
                <RefreshCw
                  size={13}
                  strokeWidth={1.5}
                  className={loading ? "zf-spin" : ""}
                />
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setPairUri("");
                  setPairNameOverride("");
                  setPairAddError(null);
                  setPairModalOpen(true);
                }}
              >
                <KeyRound size={13} strokeWidth={1.5} />
                粘贴配对码连接电脑
              </Button>
              <Button variant="primary" size="sm" onClick={openCreateSshModal}>
                <Plus size={13} strokeWidth={1.5} />
                添加 SSH 主机
              </Button>
            </div>
          }
        />

        <PanelBody className="zf-remote-card-body">
          <div className="zf-remote-toolbar">
            <Input
              leftIcon={<Search size={13} strokeWidth={1.5} />}
              placeholder="筛选主机"
              aria-label="筛选远程主机"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
            />
          </div>

          {error && (
            <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              读取主机清单失败：{error}
            </NoticeBanner>
          )}

          {filteredHosts.length === 0 ? (
            <EmptyState
              icon={<Server size={18} strokeWidth={1.5} />}
              title={hosts.length === 0 ? "暂无远程主机" : "无匹配主机"}
              description={
                hosts.length === 0
                  ? "添加 SSH/WSL 主机或粘贴配对码直连"
                  : "尝试更换搜索关键词"
              }
            />
          ) : (
            <div className="zf-remote-list">
              {filteredHosts.map((host) => {
                const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
                const toneMeta = resolveHostPhaseTone(st.phase);
                const isOnline = st.phase === "connected";
                const isProtocolMismatch = isHostProtocolMismatch(st);
                const canUpgrade = canUpgradeRemoteHost(host, st);
                const isUpgrading = upgradingHostId === host.id;
                const isBusy =
                  busyHostId === host.id || isUpgrading || isHostPhaseBusy(st.phase);
                const info = st.host_info;
                const metaParts: string[] = [formatHostSubtitle(host)];
                if (isOnline && info) {
                  metaParts.push(`${info.hostname} · ${info.os}/${info.arch}`);
                  if (info.zf_version) metaParts.push(`v${info.zf_version}`);
                } else if (st.remote_version) {
                  metaParts.push(`v${st.remote_version}`);
                }
                const canRollback =
                  isOnline && host.kind !== "paired" && Boolean(st.daemon_status?.has_prev_backup);
                const showProtocolUpgradeAction = isProtocolMismatch && canUpgrade;

                return (
                  <ListItem
                    key={host.id}
                    bordered
                    leading={<HostKindIcon kind={host.kind} size={15} />}
                    title={
                      <span className="zf-remote-item-title">
                        <span>{host.name}</span>
                        <Badge variant={toneMeta.tone} dot>
                          {toneMeta.label}
                        </Badge>
                        <Badge variant="neutral">{formatHostKindLabel(host.kind)}</Badge>
                        {((st.remote_protocol != null &&
                          st.remote_protocol !== LOCAL_PROTOCOL_VERSION) ||
                          isProtocolMismatch) && (
                          <Badge
                            variant="warn"
                            title={`远端协议 v${st.remote_protocol ?? "?"}，当前客户端期望 v${LOCAL_PROTOCOL_VERSION}`}
                          >
                            <span className="zf-tabular">
                              协议 v{st.remote_protocol ?? "?"} ≠ v{LOCAL_PROTOCOL_VERSION}
                            </span>
                          </Badge>
                        )}
                        {canUpgrade && isOnline && (
                          <button
                            type="button"
                            className="zf-remote-upgrade-chip"
                            disabled={isBusy}
                            onClick={(e) => {
                              e.stopPropagation();
                              void handleUpgradeHost(host, false);
                            }}
                          >
                            {isUpgrading ? (
                              <RefreshCw size={12} strokeWidth={1.5} className="zf-spin" />
                            ) : (
                              <ArrowUpCircle size={12} strokeWidth={1.5} />
                            )}
                            <span>{isUpgrading ? "升级中…" : "可升级 · 一键升级"}</span>
                          </button>
                        )}
                      </span>
                    }
                    subtitle={
                      <span className="zf-mono zf-tabular">{metaParts.join(" · ")}</span>
                    }
                    tags={
                      st.phase === "error" && st.message ? (
                        <span className="zf-remote-item-error">{st.message}</span>
                      ) : st.phase === "deploying" && st.message ? (
                        <span className="zf-remote-muted-line">{st.message}</span>
                      ) : undefined
                    }
                    trailing={
                      <div className="zf-remote-item-actions">
                        {showProtocolUpgradeAction && (
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={isBusy}
                            onClick={() => void handleUpgradeHost(host, false)}
                          >
                            {isUpgrading ? (
                              <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                            ) : (
                              <ArrowUpCircle size={13} strokeWidth={1.5} />
                            )}
                            {isUpgrading ? "升级中…" : "一键升级"}
                          </Button>
                        )}
                        {canRollback && (
                          <Button
                            variant="ghost"
                            size="sm"
                            disabled={isBusy}
                            onClick={() => void handleRollbackHost(host)}
                          >
                            <RotateCcw size={13} strokeWidth={1.5} />
                            回滚
                          </Button>
                        )}
                        {isOnline && (
                          <Button
                            variant="ghost"
                            size="sm"
                            title="查看守护进程状态与尾部日志"
                            onClick={() => openDaemonModal(host)}
                          >
                            <Activity size={13} strokeWidth={1.5} />
                            状态与日志
                          </Button>
                        )}
                        {host.kind !== "paired" && (
                          <Button
                            variant="ghost"
                            size="icon"
                            title={`编辑「${host.name}」`}
                            aria-label={`编辑「${host.name}」`}
                            disabled={isBusy}
                            onClick={() => openEditHostModal(host)}
                          >
                            <Pencil size={13} strokeWidth={1.5} />
                          </Button>
                        )}
                        <Button
                          variant={isOnline || showProtocolUpgradeAction ? "secondary" : "primary"}
                          size="sm"
                          disabled={isBusy}
                          onClick={() => void handleToggleHostConnection(host)}
                        >
                          {isBusy ? (
                            <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                          ) : isOnline ? (
                            <Unplug size={13} strokeWidth={1.5} />
                          ) : (
                            <Plug size={13} strokeWidth={1.5} />
                          )}
                          {isBusy
                            ? isUpgrading
                              ? "升级中…"
                              : "处理中…"
                            : isOnline
                              ? "断开"
                              : st.phase === "error"
                                ? "重连"
                                : "连接"}
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title={`删除「${host.name}」`}
                          aria-label={`删除「${host.name}」`}
                          disabled={isBusy}
                          onClick={() => setConfirmDeleteHost(host)}
                        >
                          <Trash2 size={13} strokeWidth={1.5} />
                        </Button>
                      </div>
                    }
                  />
                );
              })}
            </div>
          )}

          {/* 自动发现折叠区：~/.ssh/config 与 WSL 发行版 */}
          <div className="zf-remote-discovery">
            <button
              type="button"
              className="zf-remote-discovery-toggle"
              aria-expanded={discoveryOpen}
              onClick={() => setDiscoveryOpen((prev) => !prev)}
            >
              {discoveryOpen ? (
                <ChevronDown size={14} strokeWidth={1.5} />
              ) : (
                <ChevronRight size={14} strokeWidth={1.5} />
              )}
              <span>自动发现（SSH Config / WSL）</span>
              <Badge variant="neutral">
                <span className="zf-tabular">{totalDiscovered}</span>
              </Badge>
            </button>

            {discoveryOpen && (
              <div className="zf-remote-discovery-body">
                {totalDiscovered === 0 ? (
                  <div className="zf-remote-muted-line">
                    未发现待导入的 SSH 配置或 WSL 发行版
                  </div>
                ) : (
                  <>
                    {undiscoveredSshHosts.map((item) => {
                      const importing = busyHostId === `import:ssh:${item.alias}`;
                      return (
                        <ListItem
                          key={`ssh-cfg:${item.alias}`}
                          bordered
                          leading={<Server size={14} strokeWidth={1.5} />}
                          title={item.alias}
                          subtitle={
                            <span className="zf-mono zf-tabular">
                              {item.user ? `${item.user}@` : ""}
                              {item.hostname ?? item.alias}
                              {item.port ? `:${item.port}` : ""}
                              {item.proxy_jump ? ` · ProxyJump ${item.proxy_jump}` : ""}
                            </span>
                          }
                          trailing={
                            <Button
                              variant="secondary"
                              size="sm"
                              disabled={importing}
                              onClick={() => void handleImportSshHost(item)}
                            >
                              {importing ? (
                                <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                              ) : (
                                <Plus size={13} strokeWidth={1.5} />
                              )}
                              {importing ? "导入中…" : "导入并连接"}
                            </Button>
                          }
                        />
                      );
                    })}
                    {wslSupported &&
                      undiscoveredWslDistros.map((distro) => {
                        const importing = busyHostId === `import:wsl:${distro.name}`;
                        return (
                          <ListItem
                            key={`wsl:${distro.name}`}
                            bordered
                            leading={<Terminal size={14} strokeWidth={1.5} />}
                            title={
                              <span className="zf-remote-item-title">
                                <span>{distro.name}</span>
                                <Badge variant="neutral">WSL {distro.version}</Badge>
                                <Badge variant={distro.state === "Running" ? "ok" : "neutral"} dot>
                                  {distro.state}
                                </Badge>
                              </span>
                            }
                            subtitle={distro.is_default ? "默认发行版" : "Windows 子系统"}
                            trailing={
                              <Button
                                variant="secondary"
                                size="sm"
                                disabled={importing}
                                onClick={() => void handleImportWslDistro(distro)}
                              >
                                {importing ? (
                                  <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                                ) : (
                                  <Plus size={13} strokeWidth={1.5} />
                                )}
                                {importing ? "导入中…" : "导入并连接"}
                              </Button>
                            }
                          />
                        );
                      })}
                  </>
                )}
              </div>
            )}
          </div>
        </PanelBody>
      </Panel>

      {/* 卡片 2：本机远程被控与配对中心 */}
      <Panel>
        <PanelHeader
          title="本机远程被控与配对中心"
          icon={<Monitor size={14} strokeWidth={1.5} />}
          actions={
            <div className="zf-remote-card-actions">
              {remoteAccess && (
                <Badge variant={remoteAccess.listening ? "ok" : "neutral"} dot>
                  {remoteAccess.listening ? (
                    <span className="zf-tabular">
                      监听中 :{remoteAccess.active_port ?? remoteAccess.port}
                    </span>
                  ) : (
                    "未监听"
                  )}
                </Badge>
              )}
              <Button
                variant="ghost"
                size="icon"
                title="刷新被控端状态"
                aria-label="刷新被控端状态"
                disabled={raLoading}
                onClick={() => void loadRemoteAccess()}
              >
                <RefreshCw
                  size={13}
                  strokeWidth={1.5}
                  className={raLoading ? "zf-spin" : ""}
                />
              </Button>
            </div>
          }
        />

        <PanelBody className="zf-remote-card-body">
          <SwitchRow
            label="允许远程配对连接"
            description="开启 TLS WSS 监听以接受其他客户端配对"
            checked={Boolean(remoteAccess?.enabled)}
            disabled={raLoading || raSaving || resettingIdentity}
            tone="ok"
            onChange={(checked) => void handleToggleRemoteAccess(checked)}
          />

          {raError && (
            <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              {raError}
            </NoticeBanner>
          )}
          {remoteAccess?.last_error && (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              监听告警：{remoteAccess.last_error}
            </NoticeBanner>
          )}

          {remoteAccess?.enabled && (
            <div className="zf-remote-access-config">
              <div className="zf-form-grid-2">
                <Field label="监听地址">
                  <Input
                    className="zf-mono"
                    value={raBindAddr}
                    placeholder="0.0.0.0"
                    onChange={(e) => setRaBindAddr(e.target.value)}
                  />
                </Field>
                <Field label="监听端口" hint="0 表示系统自动分配">
                  <Input
                    className="zf-mono zf-tabular"
                    value={raPort}
                    placeholder="17860"
                    onChange={(e) => setRaPort(e.target.value)}
                  />
                </Field>
              </div>

              <Field label="访问网段策略">
                <SegmentedControl<AccessScope>
                  fullWidth
                  value={raScope}
                  onChange={setRaScope}
                  options={[
                    { value: "loopback_only", label: "仅本机反代" },
                    { value: "private_and_tailscale", label: "局域网与 Tailscale" },
                    { value: "allow_public", label: "允许公网" },
                  ]}
                />
              </Field>

              {raScope === "allow_public" && (
                <NoticeBanner
                  tone="warn"
                  icon={<ShieldAlert size={14} strokeWidth={1.5} />}
                >
                  已允许公网访问，请确认防火墙与代理策略。
                </NoticeBanner>
              )}

              <Field label="自定义反代地址" hint="可选，如 wss://zf.example.com">
                <Input
                  className="zf-mono"
                  value={raAdvertisedUrl}
                  placeholder="wss://..."
                  onChange={(e) => setRaAdvertisedUrl(e.target.value)}
                />
              </Field>

              <div className="zf-remote-config-footer">
                <span
                  className="zf-remote-fingerprint zf-mono"
                  title={remoteAccess.spki_sha256 ?? ""}
                >
                  SPKI：{formatShortFingerprint(remoteAccess.spki_sha256)}
                </span>
                <div className="zf-remote-card-actions">
                  <Button
                    variant="secondary"
                    size="sm"
                    disabled={raSaving}
                    onClick={() => void handleSaveRemoteAccessConfig()}
                  >
                    {raSaving ? "保存中…" : "保存监听配置"}
                  </Button>
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={creatingPairing}
                    onClick={() => void handleCreatePairing()}
                  >
                    {creatingPairing ? (
                      <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                    ) : (
                      <KeyRound size={13} strokeWidth={1.5} />
                    )}
                    {creatingPairing ? "生成中…" : "生成配对码"}
                  </Button>
                </div>
              </div>

              {pairingSession && pairingCountdown && (
                <div className="zf-remote-pairing-box">
                  <div className="zf-remote-pairing-top">
                    <div className="zf-remote-pairing-code-wrap">
                      <span className="zf-remote-pairing-label">一次性配对短码</span>
                      <span className="zf-remote-pairing-code zf-mono zf-tabular">
                        {formatShortCode(pairingSession.short_code)}
                      </span>
                    </div>
                    <Badge variant={pairingCountdown.expired ? "err" : "info"} dot>
                      <span className="zf-tabular">
                        {pairingCountdown.expired
                          ? "已过期，请重新生成"
                          : `剩余 ${pairingCountdown.text}`}
                      </span>
                    </Badge>
                  </div>

                  <div className="zf-remote-pairing-uri-row">
                    <Input
                      className="zf-mono"
                      readOnly
                      value={pairingSession.uri}
                      aria-label="配对链接"
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={pairingCountdown.expired}
                      onClick={() => void handleCopyPairUri()}
                    >
                      {copiedPairUri ? (
                        <Check size={13} strokeWidth={1.5} />
                      ) : (
                        <Copy size={13} strokeWidth={1.5} />
                      )}
                      {copiedPairUri ? "已复制" : "复制链接"}
                    </Button>
                  </div>

                  <div className="zf-remote-pairing-meta">
                    <span className="zf-mono" title={pairingSession.spki_sha256}>
                      指纹：{formatShortFingerprint(pairingSession.spki_sha256)}
                    </span>
                    {pairingSession.addresses.length > 0 && (
                      <span className="zf-mono zf-tabular">
                        地址：{pairingSession.addresses.join(" · ")}
                      </span>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* 已配对设备列表 */}
          <div className="zf-remote-devices-section">
            <div className="zf-remote-section-head">
              <span>已配对设备</span>
              <Badge variant="neutral">
                <span className="zf-tabular">
                  {pairedDevices.filter((d) => !d.revoked_at).length}
                </span>
              </Badge>
            </div>
            {pairedDevices.length === 0 ? (
              <div className="zf-remote-muted-line">暂无已配对的控制端设备</div>
            ) : (
              <div className="zf-remote-list">
                {pairedDevices.map((dev) => {
                  const revoked = Boolean(dev.revoked_at);
                  const devTone = revoked ? "err" : dev.online ? "ok" : "neutral";
                  const devStatusLabel = revoked ? "已吊销" : dev.online ? "在线" : "离线";
                  return (
                    <ListItem
                      key={dev.device_id}
                      bordered
                      muted={revoked}
                      leading={<Monitor size={14} strokeWidth={1.5} />}
                      title={
                        <span className="zf-remote-item-title">
                          <span>{dev.device_name}</span>
                          <Badge variant={devTone} dot>
                            {devStatusLabel}
                          </Badge>
                        </span>
                      }
                      subtitle={
                        <span className="zf-mono zf-tabular">
                          {dev.client_os}/{dev.client_arch} · 最后活跃：
                          {formatTimestamp(dev.last_seen_at)}
                        </span>
                      }
                      trailing={
                        !revoked ? (
                          <Button
                            variant="ghost"
                            size="sm"
                            disabled={revokingDeviceId === dev.device_id}
                            onClick={() => setConfirmRevokeDevice(dev)}
                          >
                            {revokingDeviceId === dev.device_id ? "吊销中…" : "吊销"}
                          </Button>
                        ) : undefined
                      }
                    />
                  );
                })}
              </div>
            )}
          </div>

          {/* 重置 TLS 身份危险操作 */}
          <div className="zf-remote-danger-row">
            <span className="zf-remote-muted-line">
              重置后证书与指纹将更新，所有已配对设备失效
            </span>
            <Button
              variant="danger"
              size="sm"
              disabled={resettingIdentity || raLoading}
              onClick={() => setConfirmResetIdentity(true)}
            >
              {resettingIdentity ? "重置中…" : "重置 TLS 身份"}
            </Button>
          </div>
        </PanelBody>
      </Panel>

      {/* 二级弹窗：添加/编辑 SSH 或 WSL 主机 */}
      <Modal
        open={sshModalOpen}
        onClose={closeSshModal}
        size="lg"
        title={sshDraft.id ? `编辑主机 · ${sshDraft.name}` : "添加 SSH / WSL 主机"}
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              disabled={savingSsh || testingSsh}
              onClick={() => setSshModalOpen(false)}
            >
              取消
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={savingSsh || testingSsh}
              onClick={() => void handleTestSsh()}
            >
              {testingSsh ? (
                <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
              ) : (
                <Activity size={13} strokeWidth={1.5} />
              )}
              {testingSsh ? "探测中…" : "测试连接"}
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={savingSsh || testingSsh}
              onClick={() => void handleSaveAndConnectSsh()}
            >
              {savingSsh ? "保存中…" : "保存并连接"}
            </Button>
          </>
        }
      >
        <div className="zf-remote-modal-form">
          {!sshDraft.id && (
            <SegmentedControl<"ssh" | "wsl">
              fullWidth
              value={sshDraft.kind}
              onChange={(nextKind) => {
                setSshDraft((prev) => ({ ...prev, kind: nextKind }));
                setProbeResult(null);
                setProbeError(null);
              }}
              options={[
                { value: "ssh", label: "SSH 服务器", icon: <Server size={13} strokeWidth={1.5} /> },
                { value: "wsl", label: "WSL 发行版", icon: <Terminal size={13} strokeWidth={1.5} /> },
              ]}
            />
          )}

          <div className="zf-form-grid-2">
            <Field label="显示名称">
              <Input
                value={sshDraft.name}
                placeholder="例如：生产开发机"
                onChange={(e) => setSshDraft((prev) => ({ ...prev, name: e.target.value }))}
              />
            </Field>
            {sshDraft.kind === "ssh" ? (
              <Field label="SSH Host / 别名">
                <Input
                  className="zf-mono"
                  value={sshDraft.ssh_host}
                  placeholder="10.0.0.42 或 dev-linux"
                  onChange={(e) =>
                    setSshDraft((prev) => ({ ...prev, ssh_host: e.target.value }))
                  }
                />
              </Field>
            ) : (
              <Field label="WSL 发行版">
                <Input
                  className="zf-mono"
                  value={sshDraft.wsl_distro}
                  placeholder="Ubuntu-24.04"
                  onChange={(e) =>
                    setSshDraft((prev) => ({ ...prev, wsl_distro: e.target.value }))
                  }
                />
              </Field>
            )}
          </div>

          {sshDraft.kind === "ssh" ? (
            <>
              <div className="zf-form-grid-2">
                <Field label="SSH 用户（可选）">
                  <Input
                    className="zf-mono"
                    value={sshDraft.ssh_user}
                    placeholder="ubuntu"
                    onChange={(e) =>
                      setSshDraft((prev) => ({ ...prev, ssh_user: e.target.value }))
                    }
                  />
                </Field>
                <Field label="端口（可选）">
                  <Input
                    className="zf-mono zf-tabular"
                    value={sshDraft.ssh_port}
                    placeholder="22"
                    onChange={(e) =>
                      setSshDraft((prev) => ({ ...prev, ssh_port: e.target.value }))
                    }
                  />
                </Field>
              </div>
              <div className="zf-form-grid-2">
                <Field label="私钥路径（可选）">
                  <Input
                    className="zf-mono"
                    value={sshDraft.ssh_identity_file}
                    placeholder="~/.ssh/id_ed25519"
                    onChange={(e) =>
                      setSshDraft((prev) => ({
                        ...prev,
                        ssh_identity_file: e.target.value,
                      }))
                    }
                  />
                </Field>
                <Field label="ProxyJump 跳板机（可选）">
                  <Input
                    className="zf-mono"
                    value={sshDraft.ssh_proxy_jump}
                    placeholder="bastion"
                    onChange={(e) =>
                      setSshDraft((prev) => ({ ...prev, ssh_proxy_jump: e.target.value }))
                    }
                  />
                </Field>
              </div>
            </>
          ) : (
            <Field label="WSL 用户（可选）">
              <Input
                className="zf-mono"
                value={sshDraft.wsl_user}
                placeholder="默认发行版用户"
                onChange={(e) => setSshDraft((prev) => ({ ...prev, wsl_user: e.target.value }))}
              />
            </Field>
          )}

          <div className="zf-form-grid-2">
            <Field label="远端数据目录（可选）">
              <Input
                className="zf-mono"
                value={sshDraft.remote_data_dir}
                placeholder="~/.zeroflow"
                onChange={(e) =>
                  setSshDraft((prev) => ({ ...prev, remote_data_dir: e.target.value }))
                }
              />
            </Field>
            <Field label="默认工作区路径（可选）">
              <Input
                className="zf-mono"
                value={sshDraft.default_workspace_path}
                placeholder="/home/ubuntu/workspace"
                onChange={(e) =>
                  setSshDraft((prev) => ({
                    ...prev,
                    default_workspace_path: e.target.value,
                  }))
                }
              />
            </Field>
          </div>

          <Field label="远端 zf 可执行文件路径（可选）">
            <Input
              className="zf-mono"
              value={sshDraft.remote_binary_path}
              placeholder="留空自动探测或部署"
              onChange={(e) =>
                setSshDraft((prev) => ({ ...prev, remote_binary_path: e.target.value }))
              }
            />
          </Field>

          {probeError && (
            <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              {probeError}
            </NoticeBanner>
          )}
          {probeResult && probeResult.reachable && (() => {
            const legacyRemote = Boolean(
              probeResult.zf_binary &&
                (!probeResult.supports_attach ||
                  probeResult.zf_protocol !== LOCAL_PROTOCOL_VERSION)
            );
            return (
              <NoticeBanner
                tone={legacyRemote ? "warn" : "ok"}
                icon={
                  legacyRemote ? (
                    <AlertTriangle size={14} strokeWidth={1.5} />
                  ) : (
                    <Check size={14} strokeWidth={1.5} />
                  )
                }
              >
                {probeResult.message ||
                  `探测成功：${probeResult.os ?? "-"}/${probeResult.arch ?? "-"} · ${
                    probeResult.zf_version ? `zf v${probeResult.zf_version}` : "尚未安装 zf"
                  }${probeResult.daemon_running ? " · Daemon 运行中" : ""}`}
              </NoticeBanner>
            );
          })()}
        </div>
      </Modal>

      {/* 二级弹窗：粘贴配对码连接电脑 */}
      <Modal
        open={pairModalOpen}
        onClose={closePairModal}
        title="粘贴配对码连接电脑"
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              disabled={pairingAdding}
              onClick={() => setPairModalOpen(false)}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={pairingAdding}
              onClick={() => void handlePairAdd()}
            >
              {pairingAdding ? "配对中…" : "配对并连接"}
            </Button>
          </>
        }
      >
        <div className="zf-remote-modal-form">
          <Field label="配对链接（zf://pair?...）">
            <Textarea
              className="zf-mono"
              rows={3}
              value={pairUri}
              placeholder="zf://pair?v=1&id=..."
              onChange={(e) => setPairUri(e.target.value)}
            />
          </Field>
          <Field label="备注名称（可选）" hint="留空则使用对方电脑主机名">
            <Input
              value={pairNameOverride}
              placeholder="例如：办公室台式机"
              onChange={(e) => setPairNameOverride(e.target.value)}
            />
          </Field>
          {pairAddError && (
            <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              {pairAddError}
            </NoticeBanner>
          )}
        </div>
      </Modal>

      {/* 二级弹窗：Daemon 状态与日志 */}
      <Modal
        open={daemonHost !== null}
        onClose={closeDaemonModal}
        size="lg"
        title={daemonHost ? `Daemon 状态与日志 · ${daemonHost.name}` : "Daemon 状态与日志"}
        subtitle={daemonLogs?.log_path ?? daemonStatus?.endpoint ?? undefined}
        footer={
          daemonHost ? (
            <>
              <Button
                variant="secondary"
                size="sm"
                disabled={daemonLoading || daemonActionBusy !== null}
                onClick={() => void loadDaemonInspector(daemonHost)}
              >
                <RefreshCw
                  size={13}
                  strokeWidth={1.5}
                  className={daemonLoading ? "zf-spin" : ""}
                />
                刷新
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={daemonActionBusy !== null}
                onClick={() => requestDaemonAction(daemonHost, "restart")}
              >
                <RotateCcw size={13} strokeWidth={1.5} />
                {daemonActionBusy === "restart" ? "重启中…" : "重启 Daemon"}
              </Button>
              <Button
                variant="danger"
                size="sm"
                disabled={daemonActionBusy !== null}
                onClick={() => requestDaemonAction(daemonHost, "stop")}
              >
                <Square size={13} strokeWidth={1.5} />
                {daemonActionBusy === "stop" ? "停止中…" : "停止 Daemon"}
              </Button>
            </>
          ) : undefined
        }
      >
        <div className="zf-remote-daemon-body">
          {daemonError && (
            <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              读取守护进程信息失败：{daemonError}
            </NoticeBanner>
          )}

          <div className="zf-remote-daemon-stats">
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">运行状态</span>
              <span className="zf-remote-stat-value">
                {daemonStatus?.running ? "运行中" : "已停止"}
              </span>
            </div>
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">PID</span>
              <span className="zf-remote-stat-value zf-mono zf-tabular">
                {daemonStatus?.pid ?? "-"}
              </span>
            </div>
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">运行时长</span>
              <span className="zf-remote-stat-value zf-tabular">
                {formatUptime(daemonStatus?.uptime_secs)}
              </span>
            </div>
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">活跃工作流</span>
              <span className="zf-remote-stat-value zf-tabular">
                {daemonStatus?.active_flows ?? 0}
              </span>
            </div>
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">活跃终端</span>
              <span className="zf-remote-stat-value zf-tabular">
                {daemonStatus?.active_ptys ?? 0}
              </span>
            </div>
            <div className="zf-remote-stat-well">
              <span className="zf-remote-stat-label">版本</span>
              <span className="zf-remote-stat-value zf-mono zf-tabular">
                {daemonStatus?.version ?? "-"}
              </span>
            </div>
          </div>

          <div className="zf-remote-log-wrap">
            <div className="zf-remote-section-head">
              <span>尾部日志</span>
              {daemonLogs?.truncated && <Badge variant="neutral">已截取末尾</Badge>}
            </div>
            <pre className="zf-remote-log-view zf-mono">
              {daemonLoading && !daemonLogs
                ? "正在读取日志…"
                : daemonLogs && daemonLogs.lines.length > 0
                  ? daemonLogs.lines.join("\n")
                  : "暂无日志输出"}
            </pre>
          </div>
        </div>
      </Modal>

      {/* 二级弹窗：删除主机确认 */}
      <Modal
        open={confirmDeleteHost !== null}
        onClose={closeDeleteHostModal}
        title="确认删除远程主机"
        footer={
          <>
            <Button variant="ghost" size="sm" onClick={() => setConfirmDeleteHost(null)}>
              取消
            </Button>
            <Button variant="danger" size="sm" onClick={() => void handleDeleteHost()}>
              确认删除
            </Button>
          </>
        }
      >
        <p className="zf-remote-confirm-text">
          确定从本地主机清单中移除「{confirmDeleteHost?.name}」吗？此操作仅断开本地通道并删除本地记录，不会停止远端主机上的守护进程或删除项目数据。
        </p>
      </Modal>

      {/* 二级弹窗：强制升级确认 */}
      <Modal
        open={confirmForceUpgradeHost !== null}
        onClose={closeForceUpgradeModal}
        title="存在运行中工作流"
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setConfirmForceUpgradeHost(null)}
            >
              取消
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => {
                const target = confirmForceUpgradeHost;
                setConfirmForceUpgradeHost(null);
                if (target) void handleUpgradeHost(target, true);
              }}
            >
              强制升级
            </Button>
          </>
        }
      >
        <p className="zf-remote-confirm-text">
          远端主机「{confirmForceUpgradeHost?.name}」当前存在正在运行的工作流。强制升级会重启远端守护进程，可能中断进行中的任务，确定继续吗？
        </p>
      </Modal>

      {/* 二级弹窗：重启或停止 Daemon 确认 */}
      <Modal
        open={confirmDaemonAction !== null}
        onClose={closeDaemonConfirmModal}
        title={
          confirmDaemonAction?.action === "stop"
            ? "确认停止远端守护进程"
            : "确认重启远端守护进程"
        }
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              disabled={daemonActionBusy !== null}
              onClick={() => setConfirmDaemonAction(null)}
            >
              取消
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={daemonActionBusy !== null}
              onClick={() => {
                if (!confirmDaemonAction) return;
                void executeDaemonAction(
                  confirmDaemonAction.host,
                  confirmDaemonAction.action,
                  true
                );
              }}
            >
              {daemonActionBusy !== null
                ? "执行中…"
                : confirmDaemonAction?.action === "stop"
                  ? "强制停止"
                  : "强制重启"}
            </Button>
          </>
        }
      >
        <p className="zf-remote-confirm-text">
          主机「{confirmDaemonAction?.host.name}」当前有{" "}
          <span className="zf-tabular">{confirmDaemonAction?.activeFlows ?? 0}</span>{" "}
          个活跃工作流。强制
          {confirmDaemonAction?.action === "stop" ? "停止" : "重启"}
          守护进程可能导致正在执行的节点中断，确定继续吗？
        </p>
      </Modal>

      {/* 二级弹窗：吊销设备确认 */}
      <Modal
        open={confirmRevokeDevice !== null}
        onClose={closeRevokeDeviceModal}
        title="确认吊销已配对设备"
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setConfirmRevokeDevice(null)}
            >
              取消
            </Button>
            <Button variant="danger" size="sm" onClick={() => void handleRevokeDevice()}>
              确认吊销
            </Button>
          </>
        }
      >
        <p className="zf-remote-confirm-text">
          吊销后，设备「{confirmRevokeDevice?.device_name}」将立即断开并无法再次连接本机，除非重新配对。
        </p>
      </Modal>

      {/* 二级弹窗：重置 TLS 身份确认 */}
      <Modal
        open={confirmResetIdentity}
        onClose={closeResetIdentityModal}
        title="确认重置 TLS 身份"
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setConfirmResetIdentity(false)}
            >
              取消
            </Button>
            <Button variant="danger" size="sm" onClick={() => void handleResetIdentity()}>
              确认重置
            </Button>
          </>
        }
      >
        <p className="zf-remote-confirm-text">
          重置将重新生成本机自签名 TLS 证书与 SPKI 指纹，所有已配对设备（当前{" "}
          <span className="zf-tabular">
            {pairedDevices.filter((d) => !d.revoked_at).length}
          </span>{" "}
          台）会立即失效，需要在客户端重新粘贴配对码连接。
        </p>
      </Modal>
    </div>
  );
}

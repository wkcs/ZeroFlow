import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  Copy,
  FolderOpen,
  Layers,
  Lock,
  PackagePlus,
  Power,
  PowerOff,
  Puzzle,
  RefreshCw,
  RotateCcw,
  Shield,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "../api";
import {
  HostScopeBar,
  RemoteHostOfflineState,
} from "../components/remote/HostScopeBar";
import {
  Badge,
  Button,
  Card,
  CardDescription,
  CardFooter,
  CardHeader,
  EmptyState,
  Field,
  Input,
  Modal,
  NoticeBanner,
  PageHeader,
  Panel,
  PanelBody,
  SegmentedControl,
  Select,
  SwitchRow,
  Textarea,
  toast,
  type BadgeVariant,
} from "../components/ui";
import { useI18n } from "../i18n";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  setHostRuntimesCache,
  useHostStore,
} from "../stores/hostStore";
import type {
  BundleApplyOutcome,
  BundlePluginApplyStatus,
  ExportPluginBundleResult,
  HostId,
  InstallPluginResponse,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  RuntimeView,
  SavedBundleRecord,
  SecurityPolicyStatus,
} from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
  onRuntimeConfigsUpdated?: (next: RuntimeView[]) => void;
  onOpenAssetPackages?: () => void;
  isRemote?: boolean;
  /** 可选：受控作用域主机 ID（缺省时由页内 `HostScopeBar` 自主管理）。 */
  hostId?: HostId;
  /** 可选：作用域主机切换回调。 */
  onHostChange?: (hostId: HostId) => void;
}

interface PendingPermissionApproval {
  spec: string;
  plugin_name: string;
  origin: string;
  permissions: Record<string, unknown>;
}

interface PendingCargoConfirmation {
  spec: string;
  crate_name: string;
  reasons: string[];
}

interface JsonSchemaProperty {
  type?: string;
  title?: string;
  description?: string;
  enum?: unknown[];
  default?: unknown;
  "x-secret"?: boolean;
}

const PLUGIN_SECRET_MASK = "********";
const BUNDLE_DEFAULT_PROFILE_VALUE = "__default__";

type BundleModalTab = "saved" | "apply" | "export";

export function shouldRefreshBundlePlugins(outcome: {
  requires_confirmation: boolean;
  plugin_results: Pick<BundlePluginApplyStatus, "status">[];
}) {
  // 安装后加载或配置也可能失败，关闭审批弹窗不会回滚已经发生的变更。
  return (
    !outcome.requires_confirmation ||
    outcome.plugin_results.some((item) => item.status === "applied" || item.status === "failed")
  );
}

function extractSchemaProperties(
  schema: Record<string, unknown> | null | undefined
): Array<[string, JsonSchemaProperty]> {
  if (!schema || !isPlainObject(schema.properties)) return [];
  return Object.entries(schema.properties).map(([key, raw]) => [
    key,
    isPlainObject(raw) ? (raw as JsonSchemaProperty) : {},
  ]);
}

function extractSchemaRequiredSet(
  schema: Record<string, unknown> | null | undefined
): Set<string> {
  if (!schema || !Array.isArray(schema.required)) return new Set();
  return new Set(schema.required.filter((item): item is string => typeof item === "string"));
}

function buildInitialFormValues(view: PluginConfigView): Record<string, unknown> {
  const props = extractSchemaProperties(view.settings_schema);
  const next: Record<string, unknown> = {};
  for (const [key, prop] of props) {
    if (prop["x-secret"] === true) {
      continue;
    }
    const existing = view.values[key];
    if (existing !== undefined && existing !== null) {
      next[key] = existing;
    } else if (prop.default !== undefined && prop.default !== null) {
      next[key] = prop.default;
    } else if (prop.type === "boolean") {
      next[key] = false;
    } else {
      next[key] = "";
    }
  }
  return next;
}

const SYSTEM_CATEGORY_LABELS: Record<string, string> = {
  all: "全部",
  core: "核心必须",
  runtime_adapter: "运行时",
  market: "市场",
  notifier: "通知",
  extension: "扩展",
};

function resolvePolicyMeta(mode?: string, loading = false) {
  if (loading && !mode) {
    return {
      label: "策略加载中…",
      tone: "neutral" as const,
      badge: "neutral" as BadgeVariant,
      Icon: Shield,
    };
  }
  if (!mode) {
    return {
      label: "策略状态未知",
      tone: "neutral" as const,
      badge: "neutral" as BadgeVariant,
      Icon: ShieldAlert,
    };
  }
  switch (mode) {
    case "strict":
      return { label: "严格模式", tone: "ok" as const, badge: "ok" as BadgeVariant, Icon: ShieldCheck };
    case "permissive":
      return { label: "宽松模式", tone: "info" as const, badge: "info" as BadgeVariant, Icon: ShieldCheck };
    case "dev":
      return { label: "开发模式", tone: "warn" as const, badge: "warn" as BadgeVariant, Icon: ShieldAlert };
    default:
      return {
        label: `未知模式 (${mode})`,
        tone: "neutral" as const,
        badge: "neutral" as BadgeVariant,
        Icon: ShieldAlert,
      };
  }
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function resolveTrustBadge(
  trustLevel: string | null | undefined,
  isCore: boolean
): { label: string; variant: BadgeVariant } {
  switch (trustLevel) {
    case "core":
      return { label: "核心", variant: "info" };
    case "verified":
      return { label: "已签名", variant: "ok" };
    case "community":
      return { label: "社区沙箱", variant: "accent" };
    case "dev":
      return { label: "开发", variant: "warn" };
    default:
      if (trustLevel) {
        return { label: trustLevel, variant: "neutral" };
      }
      return isCore
        ? { label: "核心", variant: "info" }
        : { label: "普通插件", variant: "neutral" };
  }
}

function formatPermissionValue(value: unknown): string {
  if (Array.isArray(value)) {
    return value.length === 0 ? "无" : value.map((item) => String(item)).join("、");
  }
  if (typeof value === "boolean") {
    return value ? "允许" : "禁止";
  }
  if (value === null || value === undefined) {
    return "无";
  }
  if (typeof value === "object") {
    try {
      return JSON.stringify(value);
    } catch {
      return String(value);
    }
  }
  return String(value);
}

/**
 * 系统插件管理页：
 * - 展示当前插件安全策略态势与锁文件完整性校验入口；
 * - 提供统一插件安装 Spec Modal（含权限审批与 Cargo 编译风险二次确认）；
 * - 区分核心必须插件（不可卸载）与普通插件（支持多语言/信任徽标与运行期热启停、移除）。
 */
export function PluginsView({
  plugins,
  onUpdated,
  onRuntimeConfigsUpdated,
  onOpenAssetPackages,
  isRemote = false,
  hostId: controlledHostId,
  onHostChange,
}: Props) {
  const { t } = useI18n();
  const { statuses } = useHostStore();
  const [innerHostId, setInnerHostId] = useState<HostId>(LOCAL_HOST_ID);
  const activeHostId = controlledHostId ?? innerHostId;
  const isLocalScope = activeHostId === LOCAL_HOST_ID;
  const activeHostStatus = !isLocalScope
    ? statuses[activeHostId] ?? makeDisconnectedHostStatus(activeHostId)
    : null;
  const isTargetOffline = Boolean(!isLocalScope && activeHostStatus?.phase !== "connected");
  const isRemoteScope = isRemote || !isLocalScope;
  const hostReqSeqRef = useRef(0);
  const activeHostIdRef = useRef<HostId>(activeHostId);
  activeHostIdRef.current = activeHostId;

  const [remotePlugins, setRemotePlugins] = useState<PluginDescriptor[]>([]);
  const effectivePlugins = isLocalScope ? plugins : remotePlugins;

  const [filter, setFilter] = useState("all");
  const [loading, setLoading] = useState(false);
  const [busyPlugin, setBusyPlugin] = useState<string | null>(null);
  const [policyStatus, setPolicyStatus] = useState<SecurityPolicyStatus | null>(null);
  const [policyLoading, setPolicyLoading] = useState(true);
  const [verifyingLock, setVerifyingLock] = useState(false);

  const [installModalOpen, setInstallModalOpen] = useState(false);
  const [installSpecInput, setInstallSpecInput] = useState("");
  const [installing, setInstalling] = useState(false);
  const [approvedFlags, setApprovedFlags] = useState({
    spec: "",
    approvePermissions: false,
    confirmCargoBuild: false,
  });
  const [pendingPermission, setPendingPermission] =
    useState<PendingPermissionApproval | null>(null);
  const [pendingCargo, setPendingCargo] = useState<PendingCargoConfirmation | null>(null);

  const [confirmRemove, setConfirmRemove] = useState<PluginDescriptor | null>(null);
  const [extensionsMap, setExtensionsMap] = useState<Record<string, PluginExtensionSnapshot>>({});

  // 「详情与配置」弹窗状态（声明式 JSON Schema 动态表单）
  const detailReqSeqRef = useRef(0);
  const [detailPlugin, setDetailPlugin] = useState<PluginDescriptor | null>(null);
  const [configView, setConfigView] = useState<PluginConfigView | null>(null);
  const [configLoading, setConfigLoading] = useState(false);
  const [configError, setConfigError] = useState<string | null>(null);
  const [formValues, setFormValues] = useState<Record<string, unknown>>({});
  const [secretInputs, setSecretInputs] = useState<Record<string, string>>({});
  const [savingConfig, setSavingConfig] = useState(false);

  // 「环境组合包（zf.bundle）」管理弹窗状态
  const [bundleModalOpen, setBundleModalOpen] = useState(false);
  const [bundleTab, setBundleTab] = useState<BundleModalTab>("saved");
  const [savedBundles, setSavedBundles] = useState<SavedBundleRecord[]>([]);
  const [bundlesLoading, setBundlesLoading] = useState(false);
  const [profileSelections, setProfileSelections] = useState<Record<string, string>>({});
  const [switchingBundleId, setSwitchingBundleId] = useState<string | null>(null);
  const [switchWarningsByBundle, setSwitchWarningsByBundle] = useState<Record<string, string[]>>(
    {}
  );

  const [applyContent, setApplyContent] = useState("");
  const [applyProfile, setApplyProfile] = useState("");
  const [applyingBundle, setApplyingBundle] = useState(false);
  const [applyOutcome, setApplyOutcome] = useState<BundleApplyOutcome | null>(null);
  const [bundleApplyFlags, setBundleApplyFlags] = useState({
    approvePermissions: false,
    confirmCargoBuild: false,
  });

  const [exportId, setExportId] = useState("team-dev-env");
  const [exportName, setExportName] = useState("团队研发环境配方");
  const [exportVersion, setExportVersion] = useState("0.1.0");
  const [exportDescription, setExportDescription] = useState("");
  const [exportIncludeAssets, setExportIncludeAssets] = useState(true);
  const [exportingBundle, setExportingBundle] = useState(false);
  const [exportedBundle, setExportedBundle] = useState<ExportPluginBundleResult | null>(null);
  const [copiedBundleToml, setCopiedBundleToml] = useState(false);
  const copyTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
        copyTimerRef.current = null;
      }
    };
  }, []);

  const applyPluginsUpdate = useCallback(
    (targetHostId: HostId, next: PluginDescriptor[]) => {
      if (targetHostId === LOCAL_HOST_ID) {
        onUpdated(next);
        return;
      }
      if (activeHostIdRef.current === targetHostId) {
        setRemotePlugins(next);
      }
    },
    [onUpdated]
  );

  const handleSelectHost = useCallback(
    (nextHostId: HostId) => {
      if (controlledHostId === undefined) {
        setInnerHostId(nextHostId);
      }
      onHostChange?.(nextHostId);
      // 切机时关闭旧主机相关浮层，避免误操作另一台主机的插件配置
      detailReqSeqRef.current += 1;
      setDetailPlugin(null);
      setConfigView(null);
      setConfigError(null);
      setFormValues({});
      setSecretInputs({});
      setInstallModalOpen(false);
      setPendingPermission(null);
      setPendingCargo(null);
      setConfirmRemove(null);
      setBundleModalOpen(false);
      setApplyOutcome(null);
      setSavedBundles([]);
      setExportedBundle(null);
    },
    [controlledHostId, onHostChange]
  );

  const loadExtensions = useCallback(async () => {
    const targetHostId = activeHostId;
    const seq = hostReqSeqRef.current;
    if (isTargetOffline) {
      setExtensionsMap({});
      return;
    }
    try {
      const snaps = await api.forHost(targetHostId).listPluginExtensions();
      if (activeHostIdRef.current !== targetHostId || seq !== hostReqSeqRef.current) return;
      const map: Record<string, PluginExtensionSnapshot> = {};
      for (const snap of snaps) {
        map[snap.plugin_name] = snap;
      }
      setExtensionsMap(map);
    } catch {
      // 忽略扩展清单查询的次要失败，避免阻塞插件列表展示
    }
  }, [activeHostId, isTargetOffline]);

  const loadSavedBundles = useCallback(async () => {
    if (isTargetOffline) {
      setSavedBundles([]);
      setBundlesLoading(false);
      return;
    }
    const targetHostId = activeHostId;
    const seq = hostReqSeqRef.current;
    setBundlesLoading(true);
    try {
      const list = await api.forHost(targetHostId).listPluginBundles();
      if (activeHostIdRef.current !== targetHostId || seq !== hostReqSeqRef.current) return;
      setSavedBundles(list);
      setProfileSelections((prev) => {
        const next: Record<string, string> = { ...prev };
        for (const rec of list) {
          next[rec.manifest.id] = rec.active_profile ?? BUNDLE_DEFAULT_PROFILE_VALUE;
        }
        return next;
      });
    } catch (e) {
      if (activeHostIdRef.current !== targetHostId || seq !== hostReqSeqRef.current) return;
      toast.err(String(e));
    } finally {
      if (activeHostIdRef.current === targetHostId && seq === hostReqSeqRef.current) {
        setBundlesLoading(false);
      }
    }
  }, [activeHostId, isTargetOffline]);

  useEffect(() => {
    const seq = ++hostReqSeqRef.current;
    let cancelled = false;
    setExtensionsMap({});
    // 切换主机或在线状态变化时（含外部受控切换），统一失效详情请求、关闭旧浮层并复位操作态
    detailReqSeqRef.current += 1;
    setDetailPlugin(null);
    setConfigView(null);
    setConfigError(null);
    setFormValues({});
    setSecretInputs({});
    setConfigLoading(false);
    setInstallModalOpen(false);
    setPendingPermission(null);
    setPendingCargo(null);
    setConfirmRemove(null);
    setBundleModalOpen(false);
    setApplyOutcome(null);
    setSavedBundles([]);
    setExportedBundle(null);
    setBusyPlugin(null);
    setVerifyingLock(false);
    setInstalling(false);
    setSavingConfig(false);
    setApplyingBundle(false);
    setExportingBundle(false);
    setSwitchingBundleId(null);
    if (isTargetOffline) {
      setRemotePlugins([]);
      setPolicyStatus(null);
      setPolicyLoading(false);
      setLoading(false);
      return () => {
        cancelled = true;
      };
    }

    setPolicyLoading(true);
    const hostApi = api.forHost(activeHostId);
    if (!isLocalScope) {
      setRemotePlugins([]);
      setLoading(true);
      void hostApi
        .listPlugins()
        .then((list) => {
          if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
            setRemotePlugins(list);
          }
        })
        .catch((e) => {
          if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
            toast.err(`读取远端插件失败：${String(e)}`);
          }
        })
        .finally(() => {
          if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
            setLoading(false);
          }
        });
    } else {
      setLoading(false);
    }

    hostApi
      .getSecurityPolicyStatus()
      .then((status) => {
        if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
          setPolicyStatus(status);
          setPolicyLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
          setPolicyStatus(null);
          setPolicyLoading(false);
        }
      });
    void loadExtensions();
    let unlisten: (() => void) | null = null;
    if (isLocalScope) {
      void subscribeTauriEvent("zeroflow://plugins-changed", () => {
        if (!cancelled && activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
          void loadExtensions();
        }
      })
        .then((fn) => {
          if (cancelled) fn();
          else unlisten = fn;
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [activeHostId, isLocalScope, isTargetOffline, loadExtensions]);

  const systemPlugins = useMemo(
    () => effectivePlugins.filter((p) => p.category !== "asset"),
    [effectivePlugins]
  );

  const filtered = useMemo(() => {
    if (filter === "all") return systemPlugins;
    if (filter === "core") return systemPlugins.filter((p) => p.tier === "core");
    return systemPlugins.filter((p) => p.category === filter && p.tier !== "core");
  }, [systemPlugins, filter]);

  const syncRuntimesAfterChange = async (targetHostId: HostId) => {
    if (targetHostId === LOCAL_HOST_ID && !onRuntimeConfigsUpdated) return;
    try {
      const nextRts = await api.forHost(targetHostId).listRuntimeConfigs();
      if (targetHostId === LOCAL_HOST_ID) {
        onRuntimeConfigsUpdated?.(nextRts);
      } else {
        setHostRuntimesCache(targetHostId, nextRts);
      }
    } catch {
      // 忽略次要同步错误，避免阻断插件状态更新
    }
  };

  const resetInstallWorkflow = () => {
    setInstallModalOpen(false);
    setPendingPermission(null);
    setPendingCargo(null);
    setApprovedFlags({
      spec: "",
      approvePermissions: false,
      confirmCargoBuild: false,
    });
  };

  const handleRefresh = async () => {
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setLoading(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const [list, status] = await Promise.all([
        hostApi.listPlugins(),
        hostApi.getSecurityPolicyStatus().catch(() => null),
      ]);
      if (isStale()) return;
      applyPluginsUpdate(targetHostId, list);
      if (status) setPolicyStatus(status);
      await loadExtensions();
      await syncRuntimesAfterChange(targetHostId);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setLoading(false);
      }
    }
  };

  const handleVerifyLock = async () => {
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setVerifyingLock(true);
    try {
      await api.forHost(targetHostId).verifyPluginsLock();
      if (isStale()) return;
      toast.ok("插件锁文件校验通过");
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setVerifyingLock(false);
      }
    }
  };

  const handleToggleLoad = async (p: PluginDescriptor) => {
    if (p.tier === "core" || !p.removable || isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setBusyPlugin(p.name);
    try {
      const hostApi = api.forHost(targetHostId);
      const next = p.loaded
        ? await hostApi.unloadPlugin(p.name)
        : await hostApi.loadPlugin(p.name);
      if (isStale()) return;
      applyPluginsUpdate(targetHostId, next);
      await loadExtensions();
      await syncRuntimesAfterChange(targetHostId);
      if (isStale()) return;
      toast.ok(
        p.loaded
          ? `已动态卸载普通插件「${p.attributes?.display_name || p.name}」`
          : `已动态加载普通插件「${p.attributes?.display_name || p.name}」`
      );
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setBusyPlugin(null);
      }
    }
  };

  const handleInstallOutcome = async (
    targetHostId: HostId,
    seq: number,
    spec: string,
    res: InstallPluginResponse,
    flags: { approvePermissions: boolean; confirmCargoBuild: boolean }
  ) => {
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    if (isStale()) return;
    setApprovedFlags({
      spec,
      approvePermissions: flags.approvePermissions,
      confirmCargoBuild: flags.confirmCargoBuild,
    });

    if (res.status === "installed") {
      applyPluginsUpdate(targetHostId, res.plugins);
      await loadExtensions();
      await syncRuntimesAfterChange(targetHostId);
      if (isStale()) return;
      resetInstallWorkflow();
      setInstallSpecInput("");
      toast.ok(
        `已安装并加载插件「${res.plugin.attributes?.display_name || res.plugin.name}」`
      );
      return;
    }

    if (res.status === "permission_approval_required") {
      setInstallModalOpen(false);
      setPendingCargo(null);
      setPendingPermission({
        spec,
        plugin_name: res.plugin_name,
        origin: res.origin,
        permissions: isPlainObject(res.permissions) ? res.permissions : {},
      });
      return;
    }

    setInstallModalOpen(false);
    setPendingPermission(null);
    setPendingCargo({
      spec,
      crate_name: res.crate_name,
      reasons: res.reasons ?? [],
    });
  };

  const submitInstallSpec = async (
    rawSpec: string,
    flags: { approvePermissions: boolean; confirmCargoBuild: boolean }
  ) => {
    const spec = rawSpec.trim();
    if (!spec || isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setInstalling(true);
    try {
      const res = await api.forHost(targetHostId).installPluginSpec({
        spec,
        approve_permissions: flags.approvePermissions,
        confirm_cargo_build: flags.confirmCargoBuild,
      });
      await handleInstallOutcome(targetHostId, seq, spec, res, flags);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setInstalling(false);
      }
    }
  };

  const handleOpenInstallModal = () => {
    setInstallSpecInput("");
    setPendingPermission(null);
    setPendingCargo(null);
    setApprovedFlags({
      spec: "",
      approvePermissions: false,
      confirmCargoBuild: false,
    });
    setInstallModalOpen(true);
  };

  const handleOpenBundleModal = () => {
    setBundleModalOpen(true);
    setBundleTab("saved");
    setApplyOutcome(null);
    setBundleApplyFlags({ approvePermissions: false, confirmCargoBuild: false });
    setCopiedBundleToml(false);
    void loadSavedBundles();
  };

  const handleCloseBundleModal = () => {
    if (applyingBundle || exportingBundle || switchingBundleId !== null) return;
    setBundleModalOpen(false);
  };

  const handleSwitchBundleProfile = async (record: SavedBundleRecord) => {
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    const selected =
      profileSelections[record.manifest.id] ?? BUNDLE_DEFAULT_PROFILE_VALUE;
    const targetProfile =
      selected === BUNDLE_DEFAULT_PROFILE_VALUE ? null : selected;
    setSwitchingBundleId(record.manifest.id);
    try {
      const hostApi = api.forHost(targetHostId);
      const outcome = await hostApi.switchBundleProfile({
        bundle_id: record.manifest.id,
        profile: targetProfile,
      });
      const nextPlugins = await hostApi.listPlugins();
      if (isStale()) return;
      applyPluginsUpdate(targetHostId, nextPlugins);
      await loadExtensions();
      await syncRuntimesAfterChange(targetHostId);
      await loadSavedBundles();
      if (isStale()) return;
      const profileLabel = outcome.active_profile ?? "默认基础配置";
      setSwitchWarningsByBundle((prev) => ({
        ...prev,
        [record.manifest.id]: outcome.warnings,
      }));
      toast.ok(
        `已切换组合包「${record.manifest.name}」至 ${profileLabel}（加载 ${outcome.loaded_plugins.length} 项、卸载 ${outcome.unloaded_plugins.length} 项）`
      );
      if (outcome.warnings.length > 0) {
        toast.warn(outcome.warnings.join("；"));
      }
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setSwitchingBundleId(null);
      }
    }
  };

  const submitApplyBundle = async (flags: {
    approvePermissions: boolean;
    confirmCargoBuild: boolean;
  }) => {
    const content = applyContent.trim();
    if (!content) {
      toast.warn("请先粘贴 TOML 或 JSON 格式的组合包配方内容");
      return;
    }
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setApplyingBundle(true);
    setBundleApplyFlags(flags);
    try {
      const hostApi = api.forHost(targetHostId);
      const outcome = await hostApi.applyPluginBundle({
        bundle_content: content,
        profile: applyProfile.trim() ? applyProfile.trim() : null,
        approve_permissions: flags.approvePermissions,
        confirm_cargo_build: flags.confirmCargoBuild,
      });
      if (isStale()) return;
      setApplyOutcome(outcome);
      if (shouldRefreshBundlePlugins(outcome)) {
        const nextPlugins = await hostApi.listPlugins();
        if (isStale()) return;
        applyPluginsUpdate(targetHostId, nextPlugins);
        await loadExtensions();
        await syncRuntimesAfterChange(targetHostId);
      }
      if (isStale()) return;
      if (!outcome.requires_confirmation) {
        await loadSavedBundles();
        if (isStale()) return;
        if (outcome.all_succeeded) {
          toast.ok(`组合包「${outcome.bundle_id}」应用完成`);
        } else {
          toast.warn(`组合包「${outcome.bundle_id}」部分插件未能成功应用，请查看下方详情`);
        }
      }
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setApplyingBundle(false);
      }
    }
  };

  const handleExportBundle = async () => {
    const id = exportId.trim();
    const name = exportName.trim();
    const version = exportVersion.trim() || "0.1.0";
    if (!id || !name) {
      toast.warn("请填写组合包 ID 与名称");
      return;
    }
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setExportingBundle(true);
    setCopiedBundleToml(false);
    try {
      const result = await api.forHost(targetHostId).exportPluginBundle({
        id,
        name,
        version,
        description: exportDescription,
        include_asset_packages: exportIncludeAssets,
      });
      if (isStale()) return;
      setExportedBundle(result);
      toast.ok(`已生成组合包配方「${result.manifest.id}」`);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setExportingBundle(false);
      }
    }
  };

  const handleCopyExportedToml = async () => {
    if (!exportedBundle?.toml_content) return;
    try {
      await navigator.clipboard.writeText(exportedBundle.toml_content);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      setCopiedBundleToml(true);
      toast.ok("已复制组合包 TOML 配方到剪贴板");
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedBundleToml(false);
        copyTimerRef.current = null;
      }, 1800);
    } catch {
      toast.err("写入剪贴板失败，请手动全选复制");
    }
  };

  const handlePickLocalDir = async () => {
    if (!isTauriEnv() || isRemoteScope) return;
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择包含 zpf.toml 的插件目录",
      });
      if (!picked || typeof picked !== "string") return;
      setInstallSpecInput(picked.startsWith("dir:") ? picked : `dir:${picked}`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleConfirmPermissionInstall = async () => {
    if (!pendingPermission) return;
    const sameSpec = approvedFlags.spec === pendingPermission.spec;
    await submitInstallSpec(pendingPermission.spec, {
      approvePermissions: true,
      confirmCargoBuild: sameSpec ? approvedFlags.confirmCargoBuild : false,
    });
  };

  const handleConfirmCargoInstall = async () => {
    if (!pendingCargo) return;
    const sameSpec = approvedFlags.spec === pendingCargo.spec;
    await submitInstallSpec(pendingCargo.spec, {
      approvePermissions: sameSpec ? approvedFlags.approvePermissions : false,
      confirmCargoBuild: true,
    });
  };

  const handleConfirmUninstall = async () => {
    if (!confirmRemove || isTargetOffline) return;
    const target = confirmRemove;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setBusyPlugin(target.name);
    setConfirmRemove(null);
    try {
      const next = await api.forHost(targetHostId).uninstallPlugin(target.name);
      if (isStale()) return;
      applyPluginsUpdate(targetHostId, next);
      await loadExtensions();
      await syncRuntimesAfterChange(targetHostId);
      if (isStale()) return;
      toast.ok(`已彻底移除普通插件「${target.attributes?.display_name || target.name}」`);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setBusyPlugin(null);
      }
    }
  };

  const handleOpenPluginDetail = async (plugin: PluginDescriptor) => {
    if (isTargetOffline) return;
    const targetHostId = activeHostIdRef.current;
    const hostSeq = hostReqSeqRef.current;
    const detailSeq = ++detailReqSeqRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId ||
      hostReqSeqRef.current !== hostSeq ||
      detailReqSeqRef.current !== detailSeq;
    setDetailPlugin(plugin);
    setConfigView(null);
    setConfigError(null);
    setFormValues({});
    setSecretInputs({});
    setConfigLoading(true);
    try {
      const view = await api.forHost(targetHostId).getPluginConfig(plugin.name);
      if (isStale()) return;
      setConfigView(view);
      setFormValues(buildInitialFormValues(view));
    } catch (e) {
      if (isStale()) return;
      setConfigError(String(e));
    } finally {
      if (!isStale()) {
        setConfigLoading(false);
      }
    }
  };

  const handleClosePluginDetail = () => {
    if (savingConfig) return;
    detailReqSeqRef.current += 1;
    setDetailPlugin(null);
    setConfigView(null);
    setConfigError(null);
    setFormValues({});
    setSecretInputs({});
    setConfigLoading(false);
  };

  const handleSavePluginConfig = async () => {
    if (!detailPlugin || !configView) return;
    const schemaProps = extractSchemaProperties(configView.settings_schema);
    const requiredSet = extractSchemaRequiredSet(configView.settings_schema);
    const existingSecrets = new Set(configView.secret_fields_set);
    const payloadValues: Record<string, unknown> = {};

    for (const [key, prop] of schemaProps) {
      const label = prop.title || key;
      const isRequired = requiredSet.has(key);

      if (prop["x-secret"] === true) {
        const typed = secretInputs[key] ?? "";
        if (typed.length > 0) {
          payloadValues[key] = typed;
        } else if (existingSecrets.has(key)) {
          // 留空且后端已有密文时发送掩码哨兵，确保保持原密钥不变
          payloadValues[key] = PLUGIN_SECRET_MASK;
        } else if (isRequired) {
          toast.warn(`请填写必填密钥项「${label}」`);
          return;
        }
        continue;
      }

      if (prop.type === "boolean") {
        payloadValues[key] = Boolean(formValues[key]);
        continue;
      }

      if (Array.isArray(prop.enum)) {
        const raw = formValues[key];
        const rawStr = raw === undefined || raw === null ? "" : String(raw);
        if (!rawStr) {
          if (isRequired) {
            toast.warn(`请选择必填项「${label}」`);
            return;
          }
          continue;
        }
        const matched = prop.enum.find((item) => String(item) === rawStr);
        payloadValues[key] = matched !== undefined ? matched : rawStr;
        continue;
      }

      if (prop.type === "number" || prop.type === "integer") {
        const raw = formValues[key];
        const rawStr = raw === undefined || raw === null ? "" : String(raw).trim();
        if (!rawStr) {
          if (isRequired) {
            toast.warn(`请填写必填数值项「${label}」`);
            return;
          }
          continue;
        }
        const parsed = Number(rawStr);
        if (!Number.isFinite(parsed)) {
          toast.warn(`「${label}」必须是有效数字`);
          return;
        }
        if (prop.type === "integer" && !Number.isInteger(parsed)) {
          toast.warn(`「${label}」必须是整数`);
          return;
        }
        payloadValues[key] = parsed;
        continue;
      }

      const textVal =
        formValues[key] === undefined || formValues[key] === null
          ? ""
          : String(formValues[key]);
      if (isRequired && !textVal.trim()) {
        toast.warn(`请填写必填项「${label}」`);
        return;
      }
      payloadValues[key] = textVal;
    }

    const targetHostId = activeHostIdRef.current;
    const hostSeq = hostReqSeqRef.current;
    const detailSeq = detailReqSeqRef.current;
    const isStale = () =>
      activeHostIdRef.current !== targetHostId ||
      hostReqSeqRef.current !== hostSeq ||
      detailReqSeqRef.current !== detailSeq;
    setSavingConfig(true);
    try {
      const saved = await api.forHost(targetHostId).savePluginConfig({
        plugin_name: detailPlugin.name,
        values: payloadValues,
      });
      if (isStale()) return;
      setConfigView(saved);
      setFormValues(buildInitialFormValues(saved));
      setSecretInputs({});
      toast.ok("插件配置已保存");
      if (saved.warning) {
        toast.warn(saved.warning);
      }
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setSavingConfig(false);
      }
    }
  };

  const categoryOptions = Object.entries(SYSTEM_CATEGORY_LABELS)
    .map(([value, label]) => ({
      value,
      label,
      count:
        value === "all"
          ? systemPlugins.length
          : value === "core"
          ? systemPlugins.filter((p) => p.tier === "core").length
          : systemPlugins.filter((p) => p.category === value && p.tier !== "core").length,
    }))
    .filter((opt) => opt.value === "all" || opt.count > 0 || opt.value === filter);

  const coreCount = systemPlugins.filter((p) => p.tier === "core").length;
  const normalLoadedCount = systemPlugins.filter((p) => p.tier !== "core" && p.loaded).length;
  const normalTotalCount = systemPlugins.filter((p) => p.tier !== "core").length;

  const policyMeta = resolvePolicyMeta(policyStatus?.mode, policyLoading);
  const PolicyIcon = policyMeta.Icon;
  const allowedSources = policyStatus?.allowed_sources ?? [];
  const policyWarnings = policyStatus?.warnings ?? [];
  const permissionEntries = isPlainObject(pendingPermission?.permissions)
    ? Object.entries(pendingPermission.permissions)
    : [];

  const detailExtSnap = detailPlugin ? extensionsMap[detailPlugin.name] ?? null : null;
  const detailSchemaProps = useMemo(
    () => extractSchemaProperties(configView?.settings_schema),
    [configView?.settings_schema]
  );
  const detailRequiredSet = useMemo(
    () => extractSchemaRequiredSet(configView?.settings_schema),
    [configView?.settings_schema]
  );
  const detailSecretSet = useMemo(
    () => new Set(configView?.secret_fields_set ?? []),
    [configView?.secret_fields_set]
  );
  const hasDetailExtensions = Boolean(
    detailExtSnap &&
      (detailExtSnap.tools.length > 0 ||
        detailExtSnap.commands.length > 0 ||
        detailExtSnap.hooks.length > 0 ||
        detailExtSnap.workflow_nodes.length > 0 ||
        (detailExtSnap.ui_slots?.length ?? 0) > 0)
  );

  const pendingBundlePermissions = useMemo(
    () =>
      (applyOutcome?.plugin_results ?? []).filter(
        (
          item
        ): item is Extract<
          BundleApplyOutcome["plugin_results"][number],
          { status: "permission_approval_required" }
        > => item.status === "permission_approval_required"
      ),
    [applyOutcome]
  );

  const pendingBundleCargo = useMemo(
    () =>
      (applyOutcome?.plugin_results ?? []).filter(
        (
          item
        ): item is Extract<
          BundleApplyOutcome["plugin_results"][number],
          { status: "cargo_build_confirmation_required" }
        > => item.status === "cargo_build_confirmation_required"
      ),
    [applyOutcome]
  );

  const pendingBundleFailed = useMemo(
    () =>
      (applyOutcome?.plugin_results ?? []).filter(
        (
          item
        ): item is Extract<
          BundleApplyOutcome["plugin_results"][number],
          { status: "failed" }
        > => item.status === "failed"
      ),
    [applyOutcome]
  );

  return (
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
      <HostScopeBar
        selectedHostId={activeHostId}
        onSelectHost={handleSelectHost}
        copyConfigKind="plugin_config"
        onCopied={() => void handleRefresh()}
      />

      {isTargetOffline ? (
        <Panel>
          <PanelBody>
            <RemoteHostOfflineState hostId={activeHostId} resourceLabel="系统扩展与插件配置" />
          </PanelBody>
        </Panel>
      ) : (
        <>
      <NoticeBanner
        tone={policyMeta.tone}
        icon={<PolicyIcon size={14} strokeWidth={1.5} />}
        action={
          <div style={{ display: "flex", alignItems: "center", gap: "var(--zf-gap)" }}>
            <Button
              variant="secondary"
              size="xs"
              disabled={verifyingLock}
              onClick={() => void handleVerifyLock()}
            >
              <ShieldCheck size={12} strokeWidth={1.5} />
              {verifyingLock ? "校验中…" : "校验锁文件"}
            </Button>
            {onOpenAssetPackages && (
              <Button variant="secondary" size="xs" onClick={onOpenAssetPackages}>
                {t("assets.goToPackages")} <ArrowUpRight size={12} strokeWidth={1.5} />
              </Button>
            )}
          </div>
        }
      >
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            gap: 8,
          }}
        >
          <Badge variant={policyMeta.badge}>
            {policyMeta.label}
          </Badge>
          {policyStatus?.locked_by_policy && (
            <Badge
              variant="warn"
              title={policyStatus.lock_reason || "当前安全模式由系统或组织策略锁定"}
            >
              <Lock size={11} strokeWidth={1.5} />
              策略已锁定
            </Badge>
          )}
          {allowedSources.length > 0 && (
            <Badge
              variant="neutral"
              title={allowedSources.join("\n")}
            >
              来源白名单 <span className="zf-tabular">{allowedSources.length}</span> 项
            </Badge>
          )}
          <span>
            核心插件 <span className="zf-tabular">{coreCount}</span> 项不可卸载；普通插件{" "}
            <span className="zf-tabular">
              {normalLoadedCount}/{normalTotalCount}
            </span>{" "}
            已加载，支持运行期热加载与热卸载
          </span>
          {policyStatus?.locked_by_policy && policyStatus.lock_reason && (
            <span style={{ color: "var(--zf-text-muted)" }}>
              （{policyStatus.lock_reason}）
            </span>
          )}
        </div>
      </NoticeBanner>

      {policyWarnings.length > 0 && (
        <NoticeBanner
          tone="warn"
          icon={<AlertTriangle size={14} strokeWidth={1.5} />}
        >
          {policyWarnings.join("；")}
        </NoticeBanner>
      )}

      <PageHeader
        left={
          <SegmentedControl<string>
            value={filter}
            onChange={setFilter}
            options={categoryOptions}
          />
        }
        right={
          <div style={{ display: "flex", alignItems: "center", gap: "var(--zf-gap)" }}>
            <Button
              variant="secondary"
              size="sm"
              onClick={handleOpenBundleModal}
            >
              <Layers size={14} strokeWidth={1.5} />
              组合包
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={installing}
              onClick={handleOpenInstallModal}
            >
              <PackagePlus size={14} strokeWidth={1.5} />
              {installing ? "安装中…" : "安装插件"}
            </Button>
            <Button
              variant="ghost"
              size="icon-md"
              disabled={loading}
              title={t("common.refresh")}
              aria-label={t("common.refresh")}
              onClick={() => void handleRefresh()}
            >
              <RefreshCw size={14} strokeWidth={1.5} className={loading ? "zf-spin" : ""} />
            </Button>
          </div>
        }
      />

      {filtered.length === 0 ? (
        <EmptyState
          icon={<Puzzle size={18} strokeWidth={1.5} />}
          title={t("plugins.empty")}
          description="可通过右上角「安装插件」按统一 Spec 安装（支持 npm / cargo / github / zpk / 本地目录）。"
        />
      ) : (
        <div className="zf-card-grid">
          {filtered.map((p) => {
            const isCore = p.tier === "core" || !p.removable;
            const isActive = p.loaded && p.state === "Active";
            const isFailed = p.state === "Failed" || Boolean(p.error);
            const isBusy = busyPlugin === p.name;
            const displayName = p.attributes?.display_name || p.name;
            const trustBadge = resolveTrustBadge(p.trust_level, isCore);
            const extSnap = extensionsMap[p.name];
            const canOpenDetail = !isCore && (Boolean(extSnap) || isActive);

            return (
              <Card
                key={`${p.tier}:${p.category}:${p.name}`}
                variant="subtle"
                padding="md"
                className="zf-plugin-card"
              >
                <CardHeader
                  title={displayName}
                  subtitle={
                    displayName !== p.name ? (
                      <code className="zf-mono">{p.name}</code>
                    ) : undefined
                  }
                  actions={
                    <Badge
                      variant={isActive ? "ok" : isFailed ? "err" : "neutral"}
                      dot
                    >
                      {isActive ? "已加载" : isFailed ? "异常" : "已卸载"}
                    </Badge>
                  }
                />

                <div className="zf-plugin-card-tags">
                  <Badge variant={trustBadge.variant}>{trustBadge.label}</Badge>
                  {p.loader && (
                    <Badge variant="neutral" mono>
                      {p.loader}
                    </Badge>
                  )}
                  <Badge variant="neutral">
                    {SYSTEM_CATEGORY_LABELS[p.category] ?? p.category}
                  </Badge>
                  <Badge variant="neutral" mono>
                    v{p.version}
                  </Badge>
                </div>

                <CardDescription className="zf-plugin-card-desc">
                  {p.description}
                </CardDescription>

                {p.origin && (
                  <div
                    title={p.origin}
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 4,
                      minWidth: 0,
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span style={{ flexShrink: 0 }}>来源</span>
                    <code
                      className="zf-mono"
                      style={{
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                        minWidth: 0,
                        color: "var(--zf-text-secondary)",
                      }}
                    >
                      {p.origin}
                    </code>
                  </div>
                )}

                <div className="zf-plugin-card-ifaces">
                  {p.interfaces.map((iface) => (
                    <Badge key={iface} variant="neutral" mono>
                      {iface}
                    </Badge>
                  ))}
                  {extSnap && extSnap.tools.length > 0 && (
                    <Badge variant="neutral">
                      工具 <span className="zf-tabular">{extSnap.tools.length}</span>
                    </Badge>
                  )}
                  {extSnap && extSnap.commands.length > 0 && (
                    <Badge variant="neutral">
                      命令 <span className="zf-tabular">{extSnap.commands.length}</span>
                    </Badge>
                  )}
                  {extSnap && extSnap.hooks.length > 0 && (
                    <Badge variant="neutral">
                      钩子 <span className="zf-tabular">{extSnap.hooks.length}</span>
                    </Badge>
                  )}
                  {extSnap && extSnap.workflow_nodes.length > 0 && (
                    <Badge variant="neutral">
                      节点 <span className="zf-tabular">{extSnap.workflow_nodes.length}</span>
                    </Badge>
                  )}
                  {extSnap && (extSnap.ui_slots?.length ?? 0) > 0 && (
                    <Badge variant="neutral">
                      UI <span className="zf-tabular">{extSnap.ui_slots?.length ?? 0}</span>
                    </Badge>
                  )}
                </div>

                {p.error && (
                  <NoticeBanner
                    tone="err"
                    icon={<AlertTriangle size={13} strokeWidth={1.5} />}
                  >
                    {p.error}
                  </NoticeBanner>
                )}

                <CardFooter>
                  {isCore ? (
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 4,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-muted)",
                      }}
                    >
                      <Lock size={13} strokeWidth={1.5} />
                      系统核心底线插件，不可卸载
                    </span>
                  ) : (
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        width: "100%",
                        gap: "var(--zf-gap)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: "var(--zf-gap)" }}>
                        <Button
                          variant={isActive ? "secondary" : "primary"}
                          size="xs"
                          disabled={isBusy}
                          onClick={() => void handleToggleLoad(p)}
                        >
                          {isActive ? (
                            <PowerOff size={13} strokeWidth={1.5} />
                          ) : (
                            <Power size={13} strokeWidth={1.5} />
                          )}
                          {isBusy
                            ? isActive
                              ? "卸载中…"
                              : "加载中…"
                            : isActive
                            ? "卸载"
                            : "加载"}
                        </Button>

                        {canOpenDetail && (
                          <Button
                            variant="secondary"
                            size="xs"
                            disabled={isBusy}
                            onClick={() => void handleOpenPluginDetail(p)}
                          >
                            <SlidersHorizontal size={13} strokeWidth={1.5} />
                            详情与配置
                          </Button>
                        )}
                      </div>

                      <Button
                        variant="ghost"
                        size="icon"
                        disabled={isBusy}
                        title={`移除普通插件 ${displayName}`}
                        aria-label={`移除普通插件 ${displayName}`}
                        onClick={() => setConfirmRemove(p)}
                      >
                        <Trash2 size={13} strokeWidth={1.5} />
                      </Button>
                    </div>
                  )}
                </CardFooter>
              </Card>
            );
          })}
        </div>
      )}

      <Modal
        open={installModalOpen}
        onClose={() => !installing && resetInstallWorkflow()}
        title="安装插件"
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={installing}
              onClick={resetInstallWorkflow}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={installing || !installSpecInput.trim()}
              onClick={() =>
                void submitInstallSpec(installSpecInput, {
                  approvePermissions: false,
                  confirmCargoBuild: false,
                })
              }
            >
              {installing ? "安装中…" : "安装并加载"}
            </Button>
          </>
        }
      >
        <Field
          label="插件安装 Spec"
          hint="支持 npm:@scope/pkg、cargo:crate-name、github:owner/repo、zpk:https://… 或本地目录路径；涉及权限声明或源码编译时将弹出二次确认"
          hintPlacement="below"
        >
          <div style={{ display: "flex", alignItems: "center", gap: "var(--zf-gap)" }}>
            <Input
              style={{ flex: 1, minWidth: 0 }}
              value={installSpecInput}
              onChange={(e) => setInstallSpecInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && installSpecInput.trim() && !installing) {
                  void submitInstallSpec(installSpecInput, {
                    approvePermissions: false,
                    confirmCargoBuild: false,
                  });
                }
              }}
              placeholder="npm:@scope/pkg、cargo:crate-name、github:owner/repo、zpk:https://… 或本地目录路径"
              autoFocus
            />
            {isTauriEnv() && !isRemoteScope && (
              <Button
                variant="secondary"
                size="sm"
                style={{ flexShrink: 0 }}
                disabled={installing}
                onClick={() => void handlePickLocalDir()}
              >
                <FolderOpen size={14} strokeWidth={1.5} />
                选择本地目录
              </Button>
            )}
          </div>
        </Field>
      </Modal>

      <Modal
        open={Boolean(pendingPermission)}
        onClose={() => !installing && resetInstallWorkflow()}
        title="批准插件权限"
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={installing}
              onClick={resetInstallWorkflow}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={installing}
              onClick={() => void handleConfirmPermissionInstall()}
            >
              {installing ? "安装中…" : "批准并安装"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <NoticeBanner
            tone="info"
            icon={<ShieldCheck size={14} strokeWidth={1.5} />}
          >
            插件「{pendingPermission?.plugin_name}」申请以下运行权限，确认来源可信后再继续安装
          </NoticeBanner>

          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 4,
              fontSize: "var(--zf-text-xs)",
              color: "var(--zf-text-muted)",
            }}
          >
            <span>实际来源</span>
            <code
              className="zf-mono"
              style={{
                padding: 8,
                borderRadius: "var(--zf-radius-sm)",
                background: "var(--zf-bg-surface)",
                border: "1px solid var(--zf-border-subtle)",
                color: "var(--zf-text-primary)",
                wordBreak: "break-all",
              }}
            >
              {pendingPermission?.origin}
            </code>
          </div>

          <div
            style={{
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <span
              style={{
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
                fontWeight: 500,
              }}
            >
              声明权限清单
            </span>
            {permissionEntries.length === 0 ? (
              <div
                style={{
                  fontSize: "var(--zf-text-xs)",
                  color: "var(--zf-text-secondary)",
                }}
              >
                未声明额外高危权限
              </div>
            ) : (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  padding: "8px 12px",
                  borderRadius: "var(--zf-radius-md)",
                  background: "var(--zf-bg-surface)",
                  border: "1px solid var(--zf-border-subtle)",
                }}
              >
                {permissionEntries.map(([key, value]) => (
                  <div
                    key={key}
                    style={{
                      display: "flex",
                      alignItems: "flex-start",
                      justifyContent: "space-between",
                      gap: 12,
                      fontSize: "var(--zf-text-xs)",
                    }}
                  >
                    <code
                      className="zf-mono"
                      style={{ color: "var(--zf-text-muted)", flexShrink: 0 }}
                    >
                      {key}
                    </code>
                    <span
                      style={{
                        color: "var(--zf-text-primary)",
                        textAlign: "right",
                        wordBreak: "break-word",
                      }}
                    >
                      {formatPermissionValue(value)}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      </Modal>

      <Modal
        open={Boolean(pendingCargo)}
        onClose={() => !installing && resetInstallWorkflow()}
        title="确认 Cargo 源码编译风险"
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={installing}
              onClick={resetInstallWorkflow}
            >
              取消
            </Button>
            <Button
              variant="danger"
              size="sm"
              disabled={installing}
              onClick={() => void handleConfirmCargoInstall()}
            >
              {installing ? "编译安装中…" : "已知悉风险并安装"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <NoticeBanner
            tone="warn"
            icon={<ShieldAlert size={14} strokeWidth={1.5} />}
          >
            即将从源码编译原生插件{" "}
            <code className="zf-mono">{pendingCargo?.crate_name}</code>，请核对以下风险项
          </NoticeBanner>

          <ul
            style={{
              margin: 0,
              paddingLeft: 20,
              display: "flex",
              flexDirection: "column",
              gap: 8,
              fontSize: "var(--zf-text-sm)",
              color: "var(--zf-text-secondary)",
            }}
          >
            {(pendingCargo?.reasons ?? []).map((reason, idx) => (
              <li key={idx}>{reason}</li>
            ))}
          </ul>
        </div>
      </Modal>

      <Modal
        open={Boolean(confirmRemove)}
        onClose={() => setConfirmRemove(null)}
        title="确认移除普通插件"
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => setConfirmRemove(null)}
            >
              取消
            </Button>
            <Button
              variant="danger"
              size="sm"
              onClick={() => void handleConfirmUninstall()}
            >
              确认移除
            </Button>
          </>
        }
      >
        <p style={{ margin: 0, fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          将先热卸载并从插件目录中彻底删除「
          <strong style={{ color: "var(--zf-text-primary)", fontWeight: 600 }}>
            {confirmRemove?.attributes?.display_name || confirmRemove?.name}
          </strong>
          」。移除后如需再次使用，可随时通过「安装插件」重新安装。
        </p>
      </Modal>

      <Modal
        open={Boolean(detailPlugin)}
        onClose={handleClosePluginDetail}
        title={`插件详情与配置 · ${detailPlugin?.attributes?.display_name || detailPlugin?.name || ""}`}
        subtitle={detailPlugin ? `${detailPlugin.name} · v${detailPlugin.version}` : undefined}
        size="lg"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={savingConfig}
              onClick={handleClosePluginDetail}
            >
              关闭
            </Button>
            {detailSchemaProps.length > 0 && !configLoading && !configError && (
              <Button
                variant="primary"
                size="sm"
                disabled={savingConfig}
                onClick={() => void handleSavePluginConfig()}
              >
                {savingConfig ? "保存中…" : "保存配置"}
              </Button>
            )}
          </>
        }
      >
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 16,
            overscrollBehavior: "contain",
          }}
        >
          {/* 上方扩展清单区 */}
          {hasDetailExtensions && detailExtSnap && (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div
                style={{
                  fontSize: "var(--zf-text-sm)",
                  fontWeight: 600,
                  color: "var(--zf-text-primary)",
                }}
              >
                动态扩展能力清单
              </div>

              {detailExtSnap.tools.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>工具 (Tools)</span>
                    <Badge variant="neutral">
                      <span className="zf-tabular">{detailExtSnap.tools.length}</span>
                    </Badge>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    {detailExtSnap.tools.map((tool) => (
                      <div
                        key={tool.qualified_name}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          fontSize: "var(--zf-text-xs)",
                        }}
                      >
                        <code
                          className="zf-mono"
                          style={{ color: "var(--zf-text-primary)", fontWeight: 500 }}
                        >
                          {tool.qualified_name}
                        </code>
                        {tool.description && (
                          <span style={{ color: "var(--zf-text-secondary)" }}>
                            {tool.description}
                          </span>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {detailExtSnap.commands.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>斜杠命令 (Commands)</span>
                    <Badge variant="neutral">
                      <span className="zf-tabular">{detailExtSnap.commands.length}</span>
                    </Badge>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    {detailExtSnap.commands.map((cmd) => (
                      <div
                        key={cmd.command}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          fontSize: "var(--zf-text-xs)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <code
                            className="zf-mono"
                            style={{ color: "var(--zf-text-primary)", fontWeight: 500 }}
                          >
                            {cmd.command}
                          </code>
                          {cmd.argument_hint && (
                            <code
                              className="zf-mono"
                              style={{ color: "var(--zf-text-muted)" }}
                            >
                              {cmd.argument_hint}
                            </code>
                          )}
                        </div>
                        {cmd.description && (
                          <span style={{ color: "var(--zf-text-secondary)" }}>
                            {cmd.description}
                          </span>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {detailExtSnap.hooks.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>生命周期钩子 (Hooks)</span>
                    <Badge variant="neutral">
                      <span className="zf-tabular">{detailExtSnap.hooks.length}</span>
                    </Badge>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexWrap: "wrap",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    {detailExtSnap.hooks.map((hook) => (
                      <Badge key={`${hook.point}:${hook.priority}`} variant="neutral" mono>
                        {hook.point} · 优先级{" "}
                        <span className="zf-tabular">{hook.priority}</span>
                      </Badge>
                    ))}
                  </div>
                </div>
              )}

              {detailExtSnap.workflow_nodes.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>工作流节点 (Workflow Nodes)</span>
                    <Badge variant="neutral">
                      <span className="zf-tabular">{detailExtSnap.workflow_nodes.length}</span>
                    </Badge>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    {detailExtSnap.workflow_nodes.map((node) => (
                      <div
                        key={node.node_type}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          fontSize: "var(--zf-text-xs)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <span style={{ color: "var(--zf-text-primary)", fontWeight: 500 }}>
                            {node.display_name}
                          </span>
                          <code className="zf-mono" style={{ color: "var(--zf-text-muted)" }}>
                            {node.node_type}
                          </code>
                        </div>
                        {node.description && (
                          <span style={{ color: "var(--zf-text-secondary)" }}>
                            {node.description}
                          </span>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {(detailExtSnap.ui_slots?.length ?? 0) > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <span>UI 插槽 (UI Slots)</span>
                    <Badge variant="neutral">
                      <span className="zf-tabular">{detailExtSnap.ui_slots?.length ?? 0}</span>
                    </Badge>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: 12,
                      borderRadius: "var(--zf-radius-md)",
                      background: "var(--zf-bg-surface)",
                      border: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    {(detailExtSnap.ui_slots ?? []).map((slot) => (
                      <div
                        key={`${slot.kind}:${slot.slot_id}`}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          fontSize: "var(--zf-text-xs)",
                        }}
                      >
                        <div
                          style={{
                            display: "flex",
                            flexWrap: "wrap",
                            alignItems: "center",
                            gap: 8,
                          }}
                        >
                          <span style={{ color: "var(--zf-text-primary)", fontWeight: 500 }}>
                            {slot.title}
                          </span>
                          <code className="zf-mono" style={{ color: "var(--zf-text-muted)" }}>
                            {slot.slot_id}
                          </code>
                          <Badge variant="neutral" mono>
                            {slot.kind}
                          </Badge>
                          <Badge variant={slot.layer === "iframe" ? "info" : "neutral"}>
                            {slot.layer === "iframe" ? "L2 沙箱" : "L1 声明式"}
                          </Badge>
                        </div>
                        {slot.entry_rel_path && (
                          <code className="zf-mono" style={{ color: "var(--zf-text-secondary)" }}>
                            {slot.entry_rel_path}
                          </code>
                        )}
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </div>
          )}

          {/* 下方声明式设置表单区 */}
          {configLoading ? (
            <div
              style={{
                padding: 16,
                fontSize: "var(--zf-text-sm)",
                color: "var(--zf-text-muted)",
              }}
            >
              正在加载插件配置…
            </div>
          ) : configError ? (
            <NoticeBanner
              tone="err"
              icon={<AlertTriangle size={14} strokeWidth={1.5} />}
            >
              加载插件配置失败：{configError}
            </NoticeBanner>
          ) : detailSchemaProps.length > 0 ? (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div
                style={{
                  fontSize: "var(--zf-text-sm)",
                  fontWeight: 600,
                  color: "var(--zf-text-primary)",
                }}
              >
                插件设置
              </div>
              <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                {detailSchemaProps.map(([key, prop]) => {
                  const title = prop.title || key;
                  const isRequired = detailRequiredSet.has(key);
                  const fieldLabel = isRequired ? `${title} *` : title;

                  if (prop["x-secret"] === true) {
                    const isSet = detailSecretSet.has(key);
                    const draftSecret = secretInputs[key] ?? "";
                    const secretHint = isSet
                      ? [
                          prop.description,
                          "已加密保存；留空提交将保持原密钥不变，输入新值将覆盖原密钥",
                        ]
                          .filter(Boolean)
                          .join(" · ")
                      : prop.description || "该字段将通过 SecretVault 加密落盘，绝不以明文存储";

                    return (
                      <Field
                        key={key}
                        label={fieldLabel}
                        hint={secretHint}
                        hintPlacement="below"
                      >
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                          }}
                        >
                          <Input
                            type="password"
                            autoComplete="new-password"
                            style={{ flex: 1, minWidth: 0 }}
                            disabled={savingConfig}
                            value={draftSecret}
                            placeholder={
                              isSet ? "已加密保存，留空则保持不变" : "请输入敏感密钥"
                            }
                            onChange={(e) =>
                              setSecretInputs((prev) => ({
                                ...prev,
                                [key]: e.target.value,
                              }))
                            }
                          />
                          {isSet && (
                            <Badge variant="ok">
                              <Lock size={11} strokeWidth={1.5} />
                              已加密
                            </Badge>
                          )}
                          {draftSecret.length > 0 && (
                            <Button
                              variant="ghost"
                              size="icon"
                              disabled={savingConfig}
                              title="撤销本次输入以保持原密钥"
                              aria-label="撤销本次输入以保持原密钥"
                              onClick={() =>
                                setSecretInputs((prev) => ({
                                  ...prev,
                                  [key]: "",
                                }))
                              }
                            >
                              <RotateCcw size={13} strokeWidth={1.5} />
                            </Button>
                          )}
                        </div>
                      </Field>
                    );
                  }

                  if (prop.type === "boolean") {
                    return (
                      <div
                        key={key}
                        style={{
                          padding: "8px 12px",
                          borderRadius: "var(--zf-radius-md)",
                          background: "var(--zf-bg-surface)",
                          border: "1px solid var(--zf-border-subtle)",
                        }}
                      >
                        <SwitchRow
                          label={fieldLabel}
                          description={prop.description}
                          checked={Boolean(formValues[key])}
                          disabled={savingConfig}
                          onChange={(checked) =>
                            setFormValues((prev) => ({ ...prev, [key]: checked }))
                          }
                        />
                      </div>
                    );
                  }

                  if (Array.isArray(prop.enum)) {
                    const selectOptions = prop.enum.map((item) => ({
                      value: String(item),
                      label: String(item),
                    }));
                    const currentValue =
                      formValues[key] === undefined || formValues[key] === null
                        ? ""
                        : String(formValues[key]);
                    return (
                      <Field
                        key={key}
                        label={fieldLabel}
                        hint={prop.description}
                        hintPlacement="below"
                      >
                        <Select
                          value={currentValue}
                          options={selectOptions}
                          disabled={savingConfig}
                          placeholder="请选择"
                          aria-label={title}
                          onValueChange={(nextVal) =>
                            setFormValues((prev) => ({ ...prev, [key]: nextVal }))
                          }
                        />
                      </Field>
                    );
                  }

                  if (prop.type === "number" || prop.type === "integer") {
                    const currentValue =
                      formValues[key] === undefined || formValues[key] === null
                        ? ""
                        : String(formValues[key]);
                    return (
                      <Field
                        key={key}
                        label={fieldLabel}
                        hint={prop.description}
                        hintPlacement="below"
                      >
                        <Input
                          type="number"
                          step={prop.type === "integer" ? 1 : "any"}
                          disabled={savingConfig}
                          value={currentValue}
                          placeholder={prop.type === "integer" ? "请输入整数" : "请输入数字"}
                          onChange={(e) =>
                            setFormValues((prev) => ({ ...prev, [key]: e.target.value }))
                          }
                        />
                      </Field>
                    );
                  }

                  const currentText =
                    formValues[key] === undefined || formValues[key] === null
                      ? ""
                      : String(formValues[key]);
                  return (
                    <Field
                      key={key}
                      label={fieldLabel}
                      hint={prop.description}
                      hintPlacement="below"
                    >
                      <Input
                        type="text"
                        disabled={savingConfig}
                        value={currentText}
                        placeholder={`请输入${title}`}
                        onChange={(e) =>
                          setFormValues((prev) => ({ ...prev, [key]: e.target.value }))
                        }
                      />
                    </Field>
                  );
                })}
              </div>
            </div>
          ) : !hasDetailExtensions ? (
            <EmptyState
              icon={<Puzzle size={18} strokeWidth={1.5} />}
              title="暂无扩展能力与可配置项"
              description="该插件未声明自定义工具、斜杠命令、钩子、工作流节点或设置 Schema。"
            />
          ) : (
            <div
              style={{
                padding: 12,
                borderRadius: "var(--zf-radius-md)",
                background: "var(--zf-bg-surface)",
                border: "1px solid var(--zf-border-subtle)",
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
              }}
            >
              该插件未声明可编辑的设置 Schema。
            </div>
          )}
        </div>
      </Modal>

      {/* 「环境组合包（zf.bundle）」管理 Modal */}
      <Modal
        open={bundleModalOpen}
        onClose={handleCloseBundleModal}
        title="环境组合包（zf.bundle）"
        subtitle="将多语言代码插件、非敏感默认配置叠加层与关联 .zfw 资产包打包导出、应用或热切换 Profile"
        size="lg"
        footer={
          <Button
            variant="secondary"
            size="sm"
            disabled={applyingBundle || exportingBundle || switchingBundleId !== null}
            onClick={handleCloseBundleModal}
          >
            关闭
          </Button>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <SegmentedControl<BundleModalTab>
            value={bundleTab}
            onChange={(next) => setBundleTab(next)}
            options={[
              {
                value: "saved",
                label: "已保存组合包",
                count: savedBundles.length,
              },
              {
                value: "apply",
                label: "导入 / 应用配方",
              },
              {
                value: "export",
                label: "导出当前环境",
              },
            ]}
          />

          {bundleTab === "saved" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {bundlesLoading ? (
                <div
                  style={{
                    padding: 16,
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-muted)",
                    textAlign: "center",
                  }}
                >
                  正在加载已保存组合包…
                </div>
              ) : savedBundles.length === 0 ? (
                <EmptyState
                  icon={<Layers size={18} strokeWidth={1.5} />}
                  title="暂无已保存的环境组合包"
                  description="可切换到「导入 / 应用配方」粘贴团队配方，或先在「导出当前环境」生成一份可分享的 TOML 配方。"
                />
              ) : (
                savedBundles.map((rec) => {
                  const profileEntries = Object.entries(rec.manifest.profiles ?? {});
                  const selectedProfile =
                    profileSelections[rec.manifest.id] ??
                    rec.active_profile ??
                    BUNDLE_DEFAULT_PROFILE_VALUE;
                  const isSwitching = switchingBundleId === rec.manifest.id;
                  const profileOptions = [
                    {
                      value: BUNDLE_DEFAULT_PROFILE_VALUE,
                      label: "默认基础配置",
                    },
                    ...profileEntries.map(([key, prof]) => ({
                      value: key,
                      label: prof.description ? `${key} — ${prof.description}` : key,
                    })),
                  ];

                  return (
                    <div
                      key={rec.manifest.id}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                        padding: 12,
                        borderRadius: "var(--zf-radius-md)",
                        background: "var(--zf-bg-surface)",
                        border: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          flexWrap: "wrap",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                          <span
                            style={{
                              fontSize: "var(--zf-text-sm)",
                              fontWeight: 600,
                              color: "var(--zf-text-primary)",
                            }}
                          >
                            {rec.manifest.name}
                          </span>
                          <code
                            className="zf-mono"
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              color: "var(--zf-text-muted)",
                            }}
                          >
                            {rec.manifest.id}
                          </code>
                          <Badge variant="neutral" mono>
                            v{rec.manifest.version}
                          </Badge>
                        </div>

                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <Badge variant={rec.active_profile ? "info" : "neutral"}>
                            Profile：{rec.active_profile ?? "默认基础配置"}
                          </Badge>
                          <Badge variant="neutral">
                            插件 <span className="zf-tabular">{rec.manifest.plugins.length}</span>
                          </Badge>
                          <Badge variant="neutral">
                            资产包{" "}
                            <span className="zf-tabular">
                              {rec.manifest.asset_packages.length}
                            </span>
                          </Badge>
                        </div>
                      </div>

                      {rec.manifest.description && (
                        <div
                          style={{
                            fontSize: "var(--zf-text-xs)",
                            color: "var(--zf-text-secondary)",
                            lineHeight: 1.5,
                          }}
                        >
                          {rec.manifest.description}
                        </div>
                      )}

                      {profileEntries.length > 0 && (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            paddingTop: 4,
                            borderTop: "1px solid var(--zf-border-subtle)",
                          }}
                        >
                          <div style={{ flex: 1, minWidth: 0 }}>
                            <Select
                              value={selectedProfile}
                              options={profileOptions}
                              disabled={isSwitching}
                              aria-label={`选择组合包 ${rec.manifest.name} 的目标 Profile`}
                              onValueChange={(nextVal) =>
                                setProfileSelections((prev) => ({
                                  ...prev,
                                  [rec.manifest.id]: nextVal,
                                }))
                              }
                            />
                          </div>
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={isSwitching}
                            onClick={() => void handleSwitchBundleProfile(rec)}
                          >
                            {isSwitching ? "切换中…" : "切换 Profile"}
                          </Button>
                        </div>
                      )}

                      {(switchWarningsByBundle[rec.manifest.id]?.length ?? 0) > 0 && (
                        <NoticeBanner
                          tone="warn"
                          icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                        >
                          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                            {switchWarningsByBundle[rec.manifest.id].map((warning, wi) => (
                              <div key={wi}>{warning}</div>
                            ))}
                          </div>
                        </NoticeBanner>
                      )}
                    </div>
                  );
                })
              )}
            </div>
          )}

          {bundleTab === "apply" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <NoticeBanner
                tone="info"
                icon={<ShieldCheck size={14} strokeWidth={1.5} />}
              >
                逐插件遵循当前安全策略门禁：严格模式拒载未签名插件，任何明文敏感密钥字段将被自动拦截并保留原有密钥。
              </NoticeBanner>

              <Field
                label="组合包配方（TOML 或 JSON）"
                hint="最大 1 MiB"
              >
                <Textarea
                  className="zf-mono"
                  rows={9}
                  disabled={applyingBundle}
                  value={applyContent}
                  placeholder={`schema = 1\nid = "team-suite"\nname = "团队研发组合包"\nversion = "1.0.0"\n\n[[plugins]]\nspec = "dir:./my-plugin"\nenabled = true`}
                  onChange={(e) => {
                    setApplyContent(e.target.value);
                    if (applyOutcome) {
                      setApplyOutcome(null);
                      setBundleApplyFlags({
                        approvePermissions: false,
                        confirmCargoBuild: false,
                      });
                    }
                  }}
                />
              </Field>

              <div
                style={{
                  display: "flex",
                  alignItems: "flex-end",
                  gap: 8,
                }}
              >
                <div style={{ flex: 1, minWidth: 0 }}>
                  <Field
                    label="目标 Profile（可选）"
                    hint="留空则应用默认基础配置"
                  >
                    <Input
                      type="text"
                      disabled={applyingBundle}
                      value={applyProfile}
                      placeholder="例如：strict-review"
                      onChange={(e) => setApplyProfile(e.target.value)}
                    />
                  </Field>
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={applyingBundle || !applyContent.trim()}
                  onClick={() =>
                    void submitApplyBundle({
                      approvePermissions: false,
                      confirmCargoBuild: false,
                    })
                  }
                >
                  {applyingBundle ? "应用中…" : "应用组合包"}
                </Button>
              </div>

              {applyOutcome && applyOutcome.requires_confirmation && (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    padding: 12,
                    borderRadius: "var(--zf-radius-md)",
                    background: "var(--zf-bg-surface)",
                    border: "1px solid var(--zf-border-default)",
                  }}
                >
                  <NoticeBanner
                    tone="warn"
                    icon={<ShieldAlert size={14} strokeWidth={1.5} />}
                  >
                    存在待二次确认的安全项：请仔细核查以下权限或编译期风险后再继续应用。
                  </NoticeBanner>

                  {pendingBundlePermissions.map((item) => (
                    <div
                      key={`perm:${item.spec}:${item.plugin_name}`}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        padding: 8,
                        borderRadius: "var(--zf-radius-sm)",
                        background: "var(--zf-bg-elevated)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <Badge variant="warn">待审批权限</Badge>
                        <strong style={{ fontWeight: 600 }}>{item.plugin_name}</strong>
                        <code className="zf-mono" style={{ color: "var(--zf-text-muted)" }}>
                          {item.origin}
                        </code>
                      </div>
                      {Object.entries(item.permissions ?? {}).map(([k, v]) => (
                        <div key={k} style={{ color: "var(--zf-text-secondary)" }}>
                          <code className="zf-mono">{k}</code>：{formatPermissionValue(v)}
                        </div>
                      ))}
                    </div>
                  ))}

                  {pendingBundleCargo.map((item) => (
                    <div
                      key={`cargo:${item.spec}:${item.crate_name}`}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        padding: 8,
                        borderRadius: "var(--zf-radius-sm)",
                        background: "var(--zf-bg-elevated)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <Badge variant="warn">Cargo 编译风险</Badge>
                        <strong style={{ fontWeight: 600 }}>{item.crate_name}</strong>
                      </div>
                      {item.reasons.map((reason, idx) => (
                        <div key={idx} style={{ color: "var(--zf-text-secondary)" }}>
                          • {reason}
                        </div>
                      ))}
                    </div>
                  ))}

                  {pendingBundleFailed.map((item, idx) => (
                    <div
                      key={`confirm-failed:${item.spec}:${idx}`}
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        padding: 8,
                        borderRadius: "var(--zf-radius-sm)",
                        background: "var(--zf-bg-elevated)",
                        border: "1px solid var(--zf-border-subtle)",
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <Badge variant="err">失败</Badge>
                        <code className="zf-mono">{item.plugin_name || item.spec}</code>
                      </div>
                      <div style={{ color: "var(--zf-err)" }}>{item.error}</div>
                    </div>
                  ))}

                  {applyOutcome.asset_warnings.length > 0 && (
                    <NoticeBanner
                      tone="warn"
                      icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                    >
                      {applyOutcome.asset_warnings.join("；")}
                    </NoticeBanner>
                  )}

                  <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={applyingBundle}
                      onClick={() =>
                        void submitApplyBundle({
                          approvePermissions:
                            bundleApplyFlags.approvePermissions ||
                            pendingBundlePermissions.length > 0,
                          confirmCargoBuild:
                            bundleApplyFlags.confirmCargoBuild ||
                            pendingBundleCargo.length > 0,
                        })
                      }
                    >
                      {applyingBundle
                        ? "确认并应用中…"
                        : pendingBundlePermissions.length > 0 &&
                          pendingBundleCargo.length > 0
                        ? "批准权限并确认编译后继续"
                        : pendingBundlePermissions.length > 0
                        ? "批准权限并继续应用"
                        : "确认编译风险并继续应用"}
                    </Button>
                  </div>
                </div>
              )}

              {applyOutcome && !applyOutcome.requires_confirmation && (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    padding: 12,
                    borderRadius: "var(--zf-radius-md)",
                    background: "var(--zf-bg-surface)",
                    border: "1px solid var(--zf-border-subtle)",
                    fontSize: "var(--zf-text-xs)",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <Badge variant={applyOutcome.all_succeeded ? "ok" : "warn"}>
                      {applyOutcome.all_succeeded ? "全部应用成功" : "存在失败项"}
                    </Badge>
                    <span style={{ color: "var(--zf-text-secondary)" }}>
                      组合包 <code className="zf-mono">{applyOutcome.bundle_id}</code> · 共处理{" "}
                      <span className="zf-tabular">
                        {applyOutcome.plugin_results.length}
                      </span>{" "}
                      个插件
                    </span>
                  </div>

                  {applyOutcome.plugin_results.map((item, idx) => {
                    if (item.status === "applied") {
                      return (
                        <div
                          key={`applied:${item.plugin_name}:${idx}`}
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 4,
                            padding: 8,
                            borderRadius: "var(--zf-radius-sm)",
                            background: "var(--zf-bg-elevated)",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <Badge variant="ok">已应用</Badge>
                            <code className="zf-mono">{item.plugin_name}</code>
                            <Badge variant="neutral">
                              {item.enabled ? "已启用" : "已禁用"}
                            </Badge>
                            {item.config_applied && <Badge variant="info">配置已叠加</Badge>}
                          </div>
                          {item.warnings.map((w, wi) => (
                            <div key={wi} style={{ color: "var(--zf-warn)" }}>
                              告警：{w}
                            </div>
                          ))}
                        </div>
                      );
                    }
                    if (item.status === "failed") {
                      return (
                        <div
                          key={`failed:${item.spec}:${idx}`}
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 4,
                            padding: 8,
                            borderRadius: "var(--zf-radius-sm)",
                            background: "var(--zf-bg-elevated)",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <Badge variant="err">失败</Badge>
                            <code className="zf-mono">
                              {item.plugin_name || item.spec}
                            </code>
                          </div>
                          <div style={{ color: "var(--zf-err)" }}>{item.error}</div>
                        </div>
                      );
                    }
                    return null;
                  })}

                  {applyOutcome.asset_warnings.length > 0 && (
                    <NoticeBanner
                      tone="warn"
                      icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                    >
                      {applyOutcome.asset_warnings.join("；")}
                    </NoticeBanner>
                  )}
                </div>
              )}
            </div>
          )}

          {bundleTab === "export" && (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <NoticeBanner
                tone="ok"
                icon={<ShieldCheck size={14} strokeWidth={1.5} />}
              >
                已自动剥离所有敏感密钥字段（x-secret、掩码与 vault 引用），导出的 TOML 配方可安全分享。
              </NoticeBanner>

              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                  gap: 12,
                }}
              >
                <Field label="组合包 ID" hint="小写字母/数字/-/_">
                  <Input
                    type="text"
                    disabled={exportingBundle}
                    value={exportId}
                    placeholder="team-dev-env"
                    onChange={(e) => setExportId(e.target.value)}
                  />
                </Field>
                <Field label="组合包名称">
                  <Input
                    type="text"
                    disabled={exportingBundle}
                    value={exportName}
                    placeholder="研发团队环境配方"
                    onChange={(e) => setExportName(e.target.value)}
                  />
                </Field>
                <Field label="版本号">
                  <Input
                    type="text"
                    disabled={exportingBundle}
                    value={exportVersion}
                    placeholder="0.1.0"
                    onChange={(e) => setExportVersion(e.target.value)}
                  />
                </Field>
                <Field label="说明（可选）">
                  <Input
                    type="text"
                    disabled={exportingBundle}
                    value={exportDescription}
                    placeholder="简要描述适用团队或场景"
                    onChange={(e) => setExportDescription(e.target.value)}
                  />
                </Field>
              </div>

              <div
                style={{
                  padding: "8px 12px",
                  borderRadius: "var(--zf-radius-md)",
                  background: "var(--zf-bg-surface)",
                  border: "1px solid var(--zf-border-subtle)",
                }}
              >
                <SwitchRow
                  label="包含已安装的 .zfw 业务资产包引用"
                  description="导出本机资产集市中已安装的资产包 ID 与版本列表，便于团队对齐工作流资产"
                  checked={exportIncludeAssets}
                  disabled={exportingBundle}
                  onChange={setExportIncludeAssets}
                />
              </div>

              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={exportingBundle || !exportId.trim() || !exportName.trim()}
                  onClick={() => void handleExportBundle()}
                >
                  {exportingBundle ? "生成中…" : "生成配方"}
                </Button>
                {exportedBundle && (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={() => void handleCopyExportedToml()}
                  >
                    {copiedBundleToml ? (
                      <Check size={13} strokeWidth={1.5} />
                    ) : (
                      <Copy size={13} strokeWidth={1.5} />
                    )}
                    {copiedBundleToml ? "已复制" : "一键复制 TOML"}
                  </Button>
                )}
              </div>

              {exportedBundle && (
                <Field
                  label="只读 TOML 配方预览"
                  hint={`含 ${exportedBundle.manifest.plugins.length} 个普通插件、${exportedBundle.manifest.asset_packages.length} 个资产包引用`}
                >
                  <Textarea
                    readOnly
                    className="zf-mono"
                    rows={10}
                    value={exportedBundle.toml_content}
                  />
                </Field>
              )}
            </div>
          )}
        </div>
      </Modal>
        </>
      )}
    </div>
  );
}

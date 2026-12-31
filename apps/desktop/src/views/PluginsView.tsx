import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ArrowUpRight,
  FolderOpen,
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
  SegmentedControl,
  Select,
  SwitchRow,
  toast,
  type BadgeVariant,
} from "../components/ui";
import { useI18n } from "../i18n";
import type {
  InstallPluginResponse,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  RuntimeView,
  SecurityPolicyStatus,
} from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
  onRuntimeConfigsUpdated?: (next: RuntimeView[]) => void;
  onOpenAssetPackages?: () => void;
  isRemote?: boolean;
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
}: Props) {
  const { t } = useI18n();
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

  const loadExtensions = useCallback(async () => {
    try {
      const snaps = await api.listPluginExtensions();
      const map: Record<string, PluginExtensionSnapshot> = {};
      for (const snap of snaps) {
        map[snap.plugin_name] = snap;
      }
      setExtensionsMap(map);
    } catch {
      // 忽略扩展清单查询的次要失败，避免阻塞插件列表展示
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    api
      .getSecurityPolicyStatus()
      .then((status) => {
        if (!cancelled) {
          setPolicyStatus(status);
          setPolicyLoading(false);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setPolicyStatus(null);
          setPolicyLoading(false);
        }
      });
    void loadExtensions();
    let unlisten: (() => void) | null = null;
    void subscribeTauriEvent("zeroflow://plugins-changed", () => {
      if (!cancelled) {
        void loadExtensions();
      }
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [loadExtensions]);

  const systemPlugins = useMemo(
    () => plugins.filter((p) => p.category !== "asset"),
    [plugins]
  );

  const filtered = useMemo(() => {
    if (filter === "all") return systemPlugins;
    if (filter === "core") return systemPlugins.filter((p) => p.tier === "core");
    return systemPlugins.filter((p) => p.category === filter && p.tier !== "core");
  }, [systemPlugins, filter]);

  const syncRuntimesAfterChange = async () => {
    if (!onRuntimeConfigsUpdated) return;
    try {
      const nextRts = await api.listRuntimeConfigs();
      onRuntimeConfigsUpdated(nextRts);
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
    setLoading(true);
    try {
      const [list, status] = await Promise.all([
        api.listPlugins(),
        api.getSecurityPolicyStatus().catch(() => null),
      ]);
      onUpdated(list);
      if (status) setPolicyStatus(status);
      await loadExtensions();
      await syncRuntimesAfterChange();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
    }
  };

  const handleVerifyLock = async () => {
    setVerifyingLock(true);
    try {
      await api.verifyPluginsLock();
      toast.ok("插件锁文件校验通过");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setVerifyingLock(false);
    }
  };

  const handleToggleLoad = async (p: PluginDescriptor) => {
    if (p.tier === "core" || !p.removable) return;
    setBusyPlugin(p.name);
    try {
      const next = p.loaded
        ? await api.unloadPlugin(p.name)
        : await api.loadPlugin(p.name);
      onUpdated(next);
      await loadExtensions();
      await syncRuntimesAfterChange();
      toast.ok(
        p.loaded
          ? `已动态卸载普通插件「${p.attributes?.display_name || p.name}」`
          : `已动态加载普通插件「${p.attributes?.display_name || p.name}」`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyPlugin(null);
    }
  };

  const handleInstallOutcome = async (
    spec: string,
    res: InstallPluginResponse,
    flags: { approvePermissions: boolean; confirmCargoBuild: boolean }
  ) => {
    setApprovedFlags({
      spec,
      approvePermissions: flags.approvePermissions,
      confirmCargoBuild: flags.confirmCargoBuild,
    });

    if (res.status === "installed") {
      onUpdated(res.plugins);
      await loadExtensions();
      await syncRuntimesAfterChange();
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
    if (!spec) return;
    setInstalling(true);
    try {
      const res = await api.installPluginSpec({
        spec,
        approve_permissions: flags.approvePermissions,
        confirm_cargo_build: flags.confirmCargoBuild,
      });
      await handleInstallOutcome(spec, res, flags);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setInstalling(false);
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

  const handlePickLocalDir = async () => {
    if (!isTauriEnv() || isRemote) return;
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
    if (!confirmRemove) return;
    const target = confirmRemove;
    setBusyPlugin(target.name);
    setConfirmRemove(null);
    try {
      const next = await api.uninstallPlugin(target.name);
      onUpdated(next);
      await loadExtensions();
      await syncRuntimesAfterChange();
      toast.ok(`已彻底移除普通插件「${target.attributes?.display_name || target.name}」`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyPlugin(null);
    }
  };

  const handleOpenPluginDetail = async (plugin: PluginDescriptor) => {
    const seq = ++detailReqSeqRef.current;
    setDetailPlugin(plugin);
    setConfigView(null);
    setConfigError(null);
    setFormValues({});
    setSecretInputs({});
    setConfigLoading(true);
    try {
      const view = await api.getPluginConfig(plugin.name);
      if (seq !== detailReqSeqRef.current) return;
      setConfigView(view);
      setFormValues(buildInitialFormValues(view));
    } catch (e) {
      if (seq !== detailReqSeqRef.current) return;
      setConfigError(String(e));
    } finally {
      if (seq === detailReqSeqRef.current) {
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

    setSavingConfig(true);
    try {
      const saved = await api.savePluginConfig({
        plugin_name: detailPlugin.name,
        values: payloadValues,
      });
      setConfigView(saved);
      setFormValues(buildInitialFormValues(saved));
      setSecretInputs({});
      toast.ok("插件配置已保存");
      if (saved.warning) {
        toast.warn(saved.warning);
      }
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSavingConfig(false);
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
            {isTauriEnv() && !isRemote && (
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
                      <Field key={key} label={fieldLabel} hint={secretHint}>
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
                      <Field key={key} label={fieldLabel} hint={prop.description}>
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
                      <Field key={key} label={fieldLabel} hint={prop.description}>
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
                    <Field key={key} label={fieldLabel} hint={prop.description}>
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
    </div>
  );
}

import { useEffect, useMemo, useState } from "react";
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
  Shield,
  ShieldAlert,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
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
  toast,
  type BadgeVariant,
} from "../components/ui";
import { useI18n } from "../i18n";
import type {
  InstallPluginResponse,
  PluginDescriptor,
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
    return () => {
      cancelled = true;
    };
  }, []);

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
      await syncRuntimesAfterChange();
      toast.ok(`已彻底移除普通插件「${target.attributes?.display_name || target.name}」`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyPlugin(null);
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
    </div>
  );
}

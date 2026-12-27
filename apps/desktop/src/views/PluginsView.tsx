import { useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle,
  ArrowUpRight,
  FolderPlus,
  Lock,
  Package,
  Power,
  PowerOff,
  Puzzle,
  RefreshCw,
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
} from "../components/ui";
import { useI18n } from "../i18n";
import type { PluginDescriptor, RuntimeView } from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
  onRuntimeConfigsUpdated?: (next: RuntimeView[]) => void;
  onOpenAssetPackages?: () => void;
  isRemote?: boolean;
}

const SYSTEM_CATEGORY_LABELS: Record<string, string> = {
  all: "全部",
  core: "核心必须",
  runtime_adapter: "运行时",
  market: "市场",
  notifier: "通知",
  extension: "扩展",
};

/**
 * 系统插件管理页：
 * - 严格区分「核心必须插件（不可卸载）」与「普通插件（支持运行期动态加载、卸载、目录安装与移除）」；
 * - 业务资产包（.zfw）统一在「资产中心 → 资产包」中管理。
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
  const [installModalOpen, setInstallModalOpen] = useState(false);
  const [installDirInput, setInstallDirInput] = useState("");
  const [installing, setInstalling] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState<PluginDescriptor | null>(null);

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

  const handleRefresh = async () => {
    setLoading(true);
    try {
      const list = await api.listPlugins();
      onUpdated(list);
      await syncRuntimesAfterChange();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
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

  const handlePickAndInstall = async () => {
    if (isTauriEnv() && !isRemote) {
      try {
        const picked = await open({
          directory: true,
          multiple: false,
          title: "选择包含 zpf.toml 与动态库的普通插件目录",
        });
        if (!picked || typeof picked !== "string") return;
        setInstalling(true);
        const next = await api.installPlugin(picked);
        onUpdated(next);
        await syncRuntimesAfterChange();
        toast.ok("已安装并动态加载普通插件");
      } catch (e) {
        toast.err(String(e));
      } finally {
        setInstalling(false);
      }
      return;
    }
    setInstallDirInput("");
    setInstallModalOpen(true);
  };

  const handleSubmitInstallDir = async () => {
    const dir = installDirInput.trim();
    if (!dir) return;
    setInstalling(true);
    try {
      const next = await api.installPlugin(dir);
      onUpdated(next);
      await syncRuntimesAfterChange();
      setInstallModalOpen(false);
      toast.ok("已安装并动态加载普通插件");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setInstalling(false);
    }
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
        tone="neutral"
        icon={<Package size={14} strokeWidth={1.5} />}
        action={
          onOpenAssetPackages ? (
            <Button variant="secondary" size="xs" onClick={onOpenAssetPackages}>
              {t("assets.goToPackages")} <ArrowUpRight size={12} strokeWidth={1.5} />
            </Button>
          ) : undefined
        }
      >
        核心必须插件（{coreCount} 项）随内核静态嵌入且禁止卸载；普通插件（{normalLoadedCount}/{normalTotalCount} 已加载，含各运行时适配器、市场与通知插件）支持运行期热加载与热卸载。
      </NoticeBanner>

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
              disabled={installing}
              onClick={() => void handlePickAndInstall()}
            >
              <FolderPlus size={14} strokeWidth={1.5} />
              {installing ? "安装中…" : "从目录安装"}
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
          description="可通过「从目录安装」导入动态插件，或执行 `node scripts/build-plugins.mjs --sync-home` 同步官方普通插件。"
        />
      ) : (
        <div className="zf-card-grid">
          {filtered.map((p) => {
            const isCore = p.tier === "core" || !p.removable;
            const isActive = p.loaded && p.state === "Active";
            const isFailed = p.state === "Failed" || Boolean(p.error);
            const isBusy = busyPlugin === p.name;
            const displayName = p.attributes?.display_name || p.name;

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
                  <Badge variant={isCore ? "info" : "accent"}>
                    {isCore ? "核心必须" : "普通插件"}
                  </Badge>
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
                        gap: 6,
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
        onClose={() => !installing && setInstallModalOpen(false)}
        title="从目录安装普通插件"
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              disabled={installing}
              onClick={() => setInstallModalOpen(false)}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              disabled={installing || !installDirInput.trim()}
              onClick={() => void handleSubmitInstallDir()}
            >
              {installing ? "安装中…" : "安装并加载"}
            </Button>
          </>
        }
      >
        <Field
          label="插件目录路径"
          hint="目录内需包含合法的 zpf.toml 清单及当前目标平台的动态库产物（.dylib / .so / .dll）"
        >
          <Input
            value={installDirInput}
            onChange={(e) => setInstallDirInput(e.target.value)}
            placeholder="/path/to/zf.runtime.claude"
            autoFocus
          />
        </Field>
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
          <strong style={{ color: "var(--zf-text-primary)" }}>
            {confirmRemove?.attributes?.display_name || confirmRemove?.name}
          </strong>
          」。移除后如需再次使用，可随时重新从目录安装。
        </p>
      </Modal>
    </div>
  );
}

import { useMemo, useState } from "react";
import { ArrowUpRight, Package, Puzzle, RefreshCw } from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  CardDescription,
  CardHeader,
  EmptyState,
  NoticeBanner,
  PageHeader,
  SegmentedControl,
} from "../components/ui";
import { useI18n } from "../i18n";
import type { PluginDescriptor } from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
  onOpenAssetPackages?: () => void;
}

const SYSTEM_CATEGORY_LABELS: Record<string, string> = {
  all: "全部",
  runtime_adapter: "运行时",
  hook: "Hook",
  vcs: "VCS",
  checker: "检查",
  market: "市场",
  notifier: "通知",
};

/**
 * 系统扩展清单（仅展示引擎底层内核扩展：runtime_adapter / hook / vcs / checker / market / notifier）。
 * 业务资产包（.zfw）统一在「资产中心 → 资产包」中管理。
 */
export function PluginsView({ plugins, onUpdated, onOpenAssetPackages }: Props) {
  const { t } = useI18n();
  const [category, setCategory] = useState("all");
  const [loading, setLoading] = useState(false);

  const systemPlugins = useMemo(
    () => plugins.filter((p) => p.category !== "asset"),
    [plugins]
  );

  const filtered = useMemo(
    () =>
      category === "all"
        ? systemPlugins
        : systemPlugins.filter((p) => p.category === category),
    [systemPlugins, category]
  );

  const handleRefresh = async () => {
    setLoading(true);
    try {
      const list = await api.listPlugins();
      onUpdated(list);
    } finally {
      setLoading(false);
    }
  };

  const categoryOptions = Object.entries(SYSTEM_CATEGORY_LABELS)
    .map(([value, label]) => ({
      value,
      label,
      count:
        value === "all"
          ? systemPlugins.length
          : systemPlugins.filter((p) => p.category === value).length,
    }))
    .filter((opt) => opt.value === "all" || opt.count > 0 || opt.value === category);

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0, overflowY: "auto" }}>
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
        {t("assets.extensionsMoveHint")}
      </NoticeBanner>

      <PageHeader
        left={
          <SegmentedControl<string>
            value={category}
            onChange={setCategory}
            options={categoryOptions}
          />
        }
        right={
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
        }
      />

      {filtered.length === 0 ? (
        <EmptyState icon={<Puzzle size={18} strokeWidth={1.5} />} title={t("plugins.empty")} />
      ) : (
        <div className="zf-card-grid">
          {filtered.map((p) => {
            const isActive = p.state === "Active";
            const displayName = p.attributes?.display_name || p.name;
            return (
              <Card
                key={`${p.category}:${p.name}`}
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
                    <Badge variant={isActive ? "ok" : "warn"} dot>
                      {p.state}
                    </Badge>
                  }
                />

                <div className="zf-plugin-card-tags">
                  <Badge variant="accent">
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
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}

import { useState } from "react";
import { Puzzle, RefreshCw } from "lucide-react";
import { api } from "../api";
import { Badge, Button, Card, EmptyState, SegmentedControl } from "../components/ui";
import type { PluginDescriptor } from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
}

const CATEGORY_LABELS: Record<string, string> = {
  all: "全部",
  runtime_adapter: "运行时",
  hook: "Hook",
  vcs: "VCS",
  checker: "检查",
  market: "市场",
  notifier: "通知",
};

export function PluginsView({ plugins, onUpdated }: Props) {
  const [category, setCategory] = useState("all");
  const [loading, setLoading] = useState(false);

  const filtered =
    category === "all" ? plugins : plugins.filter((p) => p.category === category);

  const handleRefresh = async () => {
    setLoading(true);
    try {
      const list = await api.listPlugins();
      onUpdated(list);
    } finally {
      setLoading(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Puzzle size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">插件</h2>
          <Badge variant="neutral" className="zf-tabular">
            {plugins.length}
          </Badge>
        </div>

        <Button
          variant="secondary"
          size="sm"
          disabled={loading}
          onClick={() => void handleRefresh()}
        >
          <RefreshCw size={14} className={loading ? "zf-spin" : ""} /> 刷新
        </Button>
      </div>

      <div>
        <SegmentedControl<string>
          value={category}
          onChange={setCategory}
          options={Object.entries(CATEGORY_LABELS).map(([value, label]) => ({
            value,
            label,
            count:
              value === "all"
                ? plugins.length
                : plugins.filter((p) => p.category === value).length,
          }))}
        />
      </div>

      {filtered.length === 0 ? (
        <EmptyState icon={<Puzzle size={18} />} title="暂无插件" />
      ) : (
        <div className="zf-card-grid">
          {filtered.map((p) => (
            <Card
              key={p.name}
              variant="subtle"
              padding="md"
              style={{ display: "flex", flexDirection: "column", gap: 8 }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                <strong className="zf-mono" style={{ fontSize: "var(--zf-text-sm)" }}>
                  {p.name}
                </strong>
                <Badge variant={p.state === "Active" ? "ok" : "warn"} dot>
                  {p.state}
                </Badge>
              </div>

              <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                <Badge variant="accent">
                  {CATEGORY_LABELS[p.category] ?? p.category}
                </Badge>
                <Badge variant="neutral" mono>
                  v{p.version}
                </Badge>
              </div>

              <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)", lineHeight: 1.55 }}>
                {p.description}
              </div>

              <div style={{ display: "flex", gap: 5, flexWrap: "wrap", paddingTop: 6, borderTop: "1px solid var(--zf-border-subtle)" }}>
                {p.interfaces.map((iface) => (
                  <Badge key={iface} variant="neutral" mono>
                    {iface}
                  </Badge>
                ))}
              </div>
            </Card>
          ))}
        </div>
      )}
    </div>
  );
}

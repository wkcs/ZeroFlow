import { Check, Cpu, Puzzle, RefreshCw } from "lucide-react";
import { Badge, Button, Card } from "../components/ui";
import type { RuntimeInfo } from "../types";

interface Props {
  runtimes: RuntimeInfo[];
  onRefresh: () => Promise<void>;
}

const BUILTIN_PLUGINS = [
  {
    id: "zf.hook.builtin",
    iface: "zeroflow.hook/interceptor@1.0.0",
    role: "强制只读 .zeroflow 金库与禁用 Runtime 原生 Subagent / Ask",
  },
  {
    id: "zf.vcs.git",
    iface: "zeroflow.vcs/vcs@1.0.0",
    role: "Git Worktree 隔离租约与隐藏 Checkpoint Ref 版本管理",
  },
  {
    id: "zf.market.local",
    iface: "zeroflow.market/registry-source@1.0.0",
    role: "本地签名 .zfw 市场包索引解析与校验安装",
  },
];

export function RuntimesPluginsView({ runtimes, onRefresh }: Props) {
  const readyCount = runtimes.filter((r) => r.authenticated).length;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 20 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Cpu size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">Runtimes</h2>
          <Badge variant="ok" dot className="zf-tabular">
            {readyCount}/{runtimes.length}
          </Badge>
        </div>

        <Button variant="secondary" size="sm" onClick={() => void onRefresh()}>
          <RefreshCw size={14} /> 重新探测
        </Button>
      </div>

      <div className="zf-card-grid">
        {runtimes.map((rt) => (
          <Card
            key={rt.id}
            variant="elevated"
            padding="md"
            style={{ display: "flex", flexDirection: "column", gap: 10 }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
              <strong style={{ fontSize: "var(--zf-text-md)" }}>{rt.display_name}</strong>
              <Badge variant={rt.authenticated ? "ok" : "warn"} dot>
                {rt.authenticated ? "已就绪" : "未就绪"}
              </Badge>
            </div>

            <div
              className="zf-mono"
              style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
            >
              id: {rt.id} · cli: {rt.cli_version ?? "N/A"}
            </div>

            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)", lineHeight: 1.5 }}>
              {rt.status_message}
            </div>

            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              {rt.capabilities.supports_resume && (
                <Badge variant="neutral">
                  <Check size={10} /> Resume
                </Badge>
              )}
              {rt.capabilities.supports_tool_blacklist && (
                <Badge variant="neutral">
                  <Check size={10} /> 工具黑名单
                </Badge>
              )}
              {rt.capabilities.supports_hooks && (
                <Badge variant="neutral">
                  <Check size={10} /> Hooks
                </Badge>
              )}
              {rt.capabilities.supports_mcp && (
                <Badge variant="neutral">
                  <Check size={10} /> MCP
                </Badge>
              )}
            </div>

            <div
              style={{
                display: "flex",
                gap: 5,
                flexWrap: "wrap",
                paddingTop: 8,
                borderTop: "1px solid var(--zf-border-subtle)",
              }}
            >
              {rt.models.map((m) => (
                <Badge key={m.id} variant="neutral" mono>
                  {m.id}
                </Badge>
              ))}
            </div>
          </Card>
        ))}
      </div>

      <div className="zf-view-header" style={{ marginTop: 4 }}>
        <div className="zf-view-title-group">
          <Puzzle size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">基础插件</h2>
          <Badge variant="neutral" className="zf-tabular">
            {BUILTIN_PLUGINS.length}
          </Badge>
        </div>
      </div>

      <div className="zf-card-grid">
        {BUILTIN_PLUGINS.map((p) => (
          <Card
            key={p.id}
            variant="subtle"
            padding="md"
            style={{ display: "flex", flexDirection: "column", gap: 8 }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong className="zf-mono" style={{ fontSize: "var(--zf-text-sm)" }}>
                {p.id}
              </strong>
              <Badge variant="ok" dot>
                Active
              </Badge>
            </div>
            <div>
              <Badge variant="neutral" mono>
                {p.iface}
              </Badge>
            </div>
            <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)", lineHeight: 1.5 }}>
              {p.role}
            </div>
          </Card>
        ))}
      </div>
    </div>
  );
}

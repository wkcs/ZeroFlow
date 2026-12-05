import { Cpu, RefreshCw } from "lucide-react";
import type { RuntimeInfo } from "../types";

interface Props {
  runtimes: RuntimeInfo[];
  onRefresh: () => Promise<void>;
}

const BUILTIN_PLUGINS = [
  { id: "zf.hook.builtin", iface: "zeroflow.hook/interceptor@1.0.0", role: "强制只读 .zeroflow 与禁原生 Subagent/Ask" },
  { id: "zf.vcs.git", iface: "zeroflow.vcs/vcs@1.0.0", role: "Worktree 租约与隐藏 Checkpoint Ref" },
  { id: "zf.market.local", iface: "zeroflow.market/registry-source@1.0.0", role: "本地 .zfw 市场索引与安装" },
];

export function RuntimesPluginsView({ runtimes, onRefresh }: Props) {
  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
        <h3 style={{ margin: 0, fontSize: 15 }}>
          <Cpu size={16} style={{ verticalAlign: "middle", marginRight: 6 }} />
          多 Agent Runtime 探测状态（ZeroPluginFW `zeroflow:runtime@1.0.0`）
        </h3>
        <button className="btn" onClick={() => void onRefresh()}>
          <RefreshCw size={14} /> 重新探测本机 CLI
        </button>
      </div>

      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(300px, 1fr))", gap: 12 }}>
        {runtimes.map((rt) => (
          <div key={rt.id} className="card" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong>{rt.display_name}</strong>
              <span className={`badge ${rt.authenticated ? "badge-ok" : "badge-warn"}`}>
                {rt.authenticated ? "已就绪" : "未安装 / 未登录"}
              </span>
            </div>
            <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
              ID: <code>{rt.id}</code> · 版本: {rt.cli_version ?? "N/A"}
            </div>
            <div style={{ fontSize: 12 }}>{rt.status_message}</div>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap", fontSize: 11 }}>
              {rt.capabilities.supports_resume && <span className="badge">Resume</span>}
              {rt.capabilities.supports_tool_blacklist && <span className="badge">工具黑名单</span>}
              {rt.capabilities.supports_hooks && <span className="badge">Hooks</span>}
              {rt.capabilities.supports_mcp && <span className="badge">MCP</span>}
            </div>
            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
              模型：{rt.models.map((m) => m.id).join(", ")}
            </div>
          </div>
        ))}
      </div>

      <h3 style={{ margin: "6px 0 0", fontSize: 15 }}>已激活的 ZeroPluginFW 基础扩展插件</h3>
      <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(300px, 1fr))", gap: 12 }}>
        {BUILTIN_PLUGINS.map((p) => (
          <div key={p.id} className="card">
            <div style={{ display: "flex", justifyContent: "space-between" }}>
              <strong>{p.id}</strong>
              <span className="badge badge-ok">Active (Static)</span>
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 4 }}>
              契约：<code>{p.iface}</code>
            </div>
            <div style={{ fontSize: 12.5, marginTop: 6 }}>{p.role}</div>
          </div>
        ))}
      </div>
    </div>
  );
}

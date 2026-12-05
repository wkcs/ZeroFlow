import { useState } from "react";
import { Play, Search } from "lucide-react";
import { api } from "../api";
import type { MarketEntry } from "../types";

interface Props {
  entries: MarketEntry[];
  hasWorkspace: boolean;
  onSearch: (query: string) => Promise<void>;
  onInstantiate: (marketId: string, version: string) => Promise<void>;
}

export function MarketView({ entries, hasWorkspace, onSearch, onInstantiate }: Props) {
  const [query, setQuery] = useState("");
  const [previewYaml, setPreviewYaml] = useState<string | null>(null);
  const [previewTitle, setPreviewTitle] = useState("");

  return (
    <div style={{ display: "grid", gridTemplateColumns: "1fr 440px", gap: 12, height: "100%" }}>
      <div className="panel-col">
        <div className="panel-header" style={{ gap: 8 }}>
          <span>工作流市场（本地签名目录 + `.zfw` 归档）</span>
          <div style={{ display: "flex", gap: 6 }}>
            <input
              className="input"
              style={{ width: 200 }}
              placeholder="搜索工作流/标签..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void onSearch(query);
              }}
            />
            <button className="btn" onClick={() => void onSearch(query)}>
              <Search size={14} /> 检索
            </button>
          </div>
        </div>
        <div className="panel-body">
          {entries.map((m) => (
            <div key={`${m.id}@${m.version}`} className="card" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <strong>
                  {m.name} <span className="badge">{m.id}@{m.version}</span>
                </strong>
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    className="btn"
                    onClick={async () => {
                      const raw = await api.marketGetYaml(m.id, m.version);
                      setPreviewTitle(`${m.id}@${m.version}`);
                      setPreviewYaml(raw);
                    }}
                  >
                    预览 DSL
                  </button>
                  <button
                    className="btn btn-primary"
                    disabled={!hasWorkspace}
                    onClick={() => void onInstantiate(m.id, m.version)}
                  >
                    <Play size={13} /> 在当前空间启动
                  </button>
                </div>
              </div>
              <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>{m.description}</div>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                {m.tags.map((t) => (
                  <span key={t} className="badge">
                    #{t}
                  </span>
                ))}
                <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                  BLAKE3: {m.blake3.slice(0, 14)}...
                </span>
              </div>
            </div>
          ))}
        </div>
      </div>

      <div className="panel-col">
        <div className="panel-header">
          <span>{previewTitle ? `源码预览: ${previewTitle}` : "选择左侧工作流预览 `.zf.yaml`"}</span>
        </div>
        <div className="panel-body">
          <pre className="mono-box">{previewYaml ?? "# 点击「预览 DSL」查看已签名打包的工作流定义"}</pre>
        </div>
      </div>
    </div>
  );
}

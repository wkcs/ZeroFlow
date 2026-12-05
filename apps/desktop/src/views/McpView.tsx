import { useEffect, useState } from "react";
import { Download, Plug, Plus, Save, Search, Trash2 } from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Select,
  ToastBanner,
} from "../components/ui";
import type { SharedMcpServer } from "../types";

interface Props {
  mcps: SharedMcpServer[];
  onUpdated: (next: SharedMcpServer[]) => void;
}

export function McpView({ mcps, onUpdated }: Props) {
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(mcps[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [mcpId, setMcpId] = useState("");
  const [mcpName, setMcpName] = useState("");
  const [mcpDesc, setMcpDesc] = useState("");
  const [mcpTransport, setMcpTransport] = useState("stdio");
  const [mcpCommand, setMcpCommand] = useState("");
  const [mcpArgsText, setMcpArgsText] = useState("");
  const [mcpUrl, setMcpUrl] = useState("");
  const [mcpEnvPairs, setMcpEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [mcpHeaderPairs, setMcpHeaderPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [mcpEnabled, setMcpEnabled] = useState(true);
  const [notice, setNotice] = useState<{ tone: "ok" | "err" | "info"; text: string } | null>(null);

  const selected = mcps.find((m) => m.id === selectedId) ?? mcps[0] ?? null;

  useEffect(() => {
    if (isNew || !selected) return;
    setMcpId(selected.id);
    setMcpName(selected.name);
    setMcpDesc(selected.description);
    setMcpTransport(selected.transport);
    setMcpCommand(selected.command ?? "");
    setMcpArgsText(selected.args.join(" "));
    setMcpUrl(selected.url ?? "");
    setMcpEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
    setMcpHeaderPairs(Object.entries(selected.headers).map(([key, value]) => ({ key, value })));
    setMcpEnabled(selected.enabled);
  }, [selected?.id, selected?.updated_at, isNew]);

  const handleNew = () => {
    setIsNew(true);
    setMcpId("");
    setMcpName("");
    setMcpDesc("");
    setMcpTransport("stdio");
    setMcpCommand("npx");
    setMcpArgsText("");
    setMcpUrl("");
    setMcpEnvPairs([]);
    setMcpHeaderPairs([]);
    setMcpEnabled(true);
  };

  const handleSave = async () => {
    try {
      const env: Record<string, string> = {};
      for (const r of mcpEnvPairs) {
        if (r.key.trim()) env[r.key.trim()] = r.value;
      }
      const headers: Record<string, string> = {};
      for (const r of mcpHeaderPairs) {
        if (r.key.trim()) headers[r.key.trim()] = r.value;
      }
      const saved = await api.saveSharedMcp({
        id: mcpId.trim(),
        name: mcpName.trim() || mcpId.trim(),
        description: mcpDesc.trim(),
        transport: mcpTransport,
        command: mcpTransport === "stdio" ? mcpCommand.trim() || null : null,
        args:
          mcpTransport === "stdio"
            ? mcpArgsText
                .split(/\s+/)
                .map((s) => s.trim())
                .filter(Boolean)
            : [],
        url: mcpTransport !== "stdio" ? mcpUrl.trim() || null : null,
        headers,
        env,
        enabled: mcpEnabled,
        tags: [],
      });
      const next = await api.listSharedMcps();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      setNotice({ tone: "ok", text: `已保存 ${saved.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const handleDelete = async () => {
    if (!selected) return;
    try {
      await api.deleteSharedMcp(selected.id);
      const next = await api.listSharedMcps();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      setNotice({ tone: "ok", text: `已删除 ${selected.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const handleScanLocal = async () => {
    try {
      const next = await api.scanLocalMcps();
      onUpdated(next);
      setNotice({ tone: "info", text: `共 ${next.length} 个 MCP` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const filtered = mcps.filter((m) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      m.id.toLowerCase().includes(q) ||
      m.name.toLowerCase().includes(q) ||
      m.description.toLowerCase().includes(q)
    );
  });

  const isCore = mcpId === "zeroflow-core";
  const kvPairs = mcpTransport === "stdio" ? mcpEnvPairs : mcpHeaderPairs;
  const setKvPairs = mcpTransport === "stdio" ? setMcpEnvPairs : setMcpHeaderPairs;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Plug size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">MCP</h2>
          <Badge variant="neutral" className="zf-tabular">
            {mcps.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 200 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button variant="secondary" size="sm" onClick={() => void handleScanLocal()}>
            <Download size={14} /> 导入本机
          </Button>
          <Button variant="primary" size="sm" onClick={handleNew}>
            <Plus size={14} /> 新建
          </Button>
        </div>
      </div>

      {notice && (
        <ToastBanner tone={notice.tone} onClose={() => setNotice(null)}>
          {notice.text}
        </ToastBanner>
      )}

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="MCP Servers" icon={<Plug size={14} />} />
          <PanelBody>
            {filtered.length === 0 ? (
              <EmptyState title="暂无 MCP" />
            ) : (
              filtered.map((m) => {
                const active = !isNew && selected?.id === m.id;
                return (
                  <Card
                    key={m.id}
                    variant="interactive"
                    selected={active}
                    padding="sm"
                    onClick={() => {
                      setIsNew(false);
                      setSelectedId(m.id);
                    }}
                    style={{ display: "flex", flexDirection: "column", gap: 4 }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                      <strong style={{ fontSize: "var(--zf-text-sm)" }}>{m.name}</strong>
                      <div style={{ display: "flex", gap: 4 }}>
                        <Badge variant="neutral" mono>
                          {m.transport}
                        </Badge>
                        <Badge variant={m.enabled ? "ok" : "warn"}>{m.source}</Badge>
                      </div>
                    </div>
                    <code className="zf-model-id">{m.id}</code>
                    {m.description && (
                      <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                        {m.description}
                      </span>
                    )}
                  </Card>
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<Plug size={18} />} title="选择或新建 MCP" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader title={isNew ? "新建 MCP" : selected?.name ?? mcpId} />
              <PanelBody style={{ gap: 12 }}>
                <div className="zf-form-grid-2">
                  <Field label="ID">
                    <Input
                      className="zf-mono"
                      disabled={!isNew && !!selected}
                      placeholder="github"
                      value={mcpId}
                      onChange={(e) => setMcpId(e.target.value)}
                    />
                  </Field>
                  <Field label="名称">
                    <Input value={mcpName} onChange={(e) => setMcpName(e.target.value)} />
                  </Field>
                </div>

                <div className="zf-form-grid-2">
                  <Field label="协议">
                    <Select
                      value={mcpTransport}
                      disabled={isCore}
                      onChange={(e) => setMcpTransport(e.target.value)}
                    >
                      <option value="stdio">stdio</option>
                      <option value="http">http</option>
                      <option value="sse">sse</option>
                    </Select>
                  </Field>
                  <Field label="描述">
                    <Input value={mcpDesc} onChange={(e) => setMcpDesc(e.target.value)} />
                  </Field>
                </div>

                {mcpTransport === "stdio" ? (
                  <div className="zf-form-grid-2">
                    <Field label="命令">
                      <Input
                        className="zf-mono"
                        disabled={isCore}
                        placeholder="npx"
                        value={mcpCommand}
                        onChange={(e) => setMcpCommand(e.target.value)}
                      />
                    </Field>
                    <Field label="参数">
                      <Input
                        className="zf-mono"
                        disabled={isCore}
                        placeholder="空格分隔"
                        value={mcpArgsText}
                        onChange={(e) => setMcpArgsText(e.target.value)}
                      />
                    </Field>
                  </div>
                ) : (
                  <Field label="URL">
                    <Input
                      className="zf-mono"
                      placeholder="https://example.com/mcp"
                      value={mcpUrl}
                      onChange={(e) => setMcpUrl(e.target.value)}
                    />
                  </Field>
                )}

                <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: "var(--zf-text-xs)" }}>
                  <input
                    type="checkbox"
                    disabled={isCore}
                    checked={mcpEnabled}
                    onChange={(e) => setMcpEnabled(e.target.checked)}
                  />
                  启用
                </label>

                <Field label={mcpTransport === "stdio" ? "环境变量" : "Headers"}>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {kvPairs.map((row, idx) => (
                      <div key={idx} className="zf-kv-row">
                        <Input
                          className="zf-mono"
                          placeholder="KEY"
                          value={row.key}
                          onChange={(e) =>
                            setKvPairs((prev) =>
                              prev.map((item, i) =>
                                i === idx ? { ...item, key: e.target.value } : item
                              )
                            )
                          }
                        />
                        <Input
                          className="zf-mono"
                          placeholder="VALUE"
                          value={row.value}
                          onChange={(e) =>
                            setKvPairs((prev) =>
                              prev.map((item, i) =>
                                i === idx ? { ...item, value: e.target.value } : item
                              )
                            )
                          }
                        />
                        <Button
                          variant="ghost"
                          size="icon"
                          onClick={() =>
                            setKvPairs((prev) => prev.filter((_, i) => i !== idx))
                          }
                        >
                          <Trash2 size={13} />
                        </Button>
                      </div>
                    ))}
                    <div>
                      <Button
                        variant="outline"
                        size="xs"
                        onClick={() =>
                          setKvPairs((prev) => [...prev, { key: "", value: "" }])
                        }
                      >
                        <Plus size={12} /> 添加
                      </Button>
                    </div>
                  </div>
                </Field>
              </PanelBody>
              <PanelFooter>
                <div>
                  {!isNew && selected && !isCore && (
                    <Button variant="danger" size="sm" onClick={() => void handleDelete()}>
                      <Trash2 size={14} /> 删除
                    </Button>
                  )}
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={!mcpId.trim()}
                  onClick={() => void handleSave()}
                >
                  <Save size={14} /> 保存
                </Button>
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}

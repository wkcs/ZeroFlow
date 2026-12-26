import { useEffect, useState } from "react";
import {
  Bookmark,
  CheckCircle2,
  Code2,
  Download,
  Lock,
  Plug,
  Plus,
  RefreshCw,
  Save,
  Search,
  Trash2,
  Wifi,
  XCircle,
} from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Select,
  Textarea,
  toast,
} from "../components/ui";
import type { McpTestResult, SharedMcpInput, SharedMcpServer } from "../types";

interface Props {
  mcps: SharedMcpServer[];
  onUpdated: (next: SharedMcpServer[]) => void;
  isRemote?: boolean;
}

const MCP_PRESETS: Array<{
  id: string;
  name: string;
  description: string;
  transport: "stdio" | "http";
  command?: string;
  args?: string[];
  envKeys?: string[];
}> = [
  {
    id: "github",
    name: "GitHub",
    description: "管理 Issue、PR、代码检索与仓库操作",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-github"],
    envKeys: ["GITHUB_PERSONAL_ACCESS_TOKEN"],
  },
  {
    id: "playwright",
    name: "Playwright 浏览器",
    description: "端到端 UI 自动化测试、页面截图与 DOM 验收",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@playwright/mcp@latest"],
  },
  {
    id: "postgres",
    name: "PostgreSQL",
    description: "只读/受控数据库 Schema 探查与 SQL 诊断",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-postgres", "postgresql://localhost:5432/mydb"],
  },
  {
    id: "filesystem",
    name: "Filesystem",
    description: "跨目录受控文件读写服务",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-filesystem", "."],
  },
  {
    id: "context7",
    name: "Context7 文档检索",
    description: "拉取最新第三方框架与 SDK 官方 API 文档",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@upstash/context7-mcp"],
  },
  {
    id: "memory",
    name: "Knowledge Graph Memory",
    description: "跨会话结构化知识图谱记忆存储",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-memory"],
  },
];

export function McpView({ mcps, onUpdated, isRemote = false }: Props) {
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

  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<McpTestResult | null>(null);
  const [presetModalOpen, setPresetModalOpen] = useState(false);
  const [jsonImportOpen, setJsonImportOpen] = useState(false);
  const [jsonDraft, setJsonDraft] = useState(
    `{\n  "mcpServers": {\n    "github": {\n      "command": "npx",\n      "args": ["-y", "@modelcontextprotocol/server-github"],\n      "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "" }\n    }\n  }\n}`
  );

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
    setTestResult(null);
  }, [selected?.id, selected?.updated_at, isNew]);

  const buildInput = (): SharedMcpInput => {
    const env: Record<string, string> = {};
    for (const r of mcpEnvPairs) {
      if (r.key.trim()) env[r.key.trim()] = r.value;
    }
    const headers: Record<string, string> = {};
    for (const r of mcpHeaderPairs) {
      if (r.key.trim()) headers[r.key.trim()] = r.value;
    }
    return {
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
    };
  };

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
    setTestResult(null);
  };

  const applyPreset = (preset: (typeof MCP_PRESETS)[number]) => {
    setIsNew(true);
    setMcpId(preset.id);
    setMcpName(preset.name);
    setMcpDesc(preset.description);
    setMcpTransport(preset.transport);
    setMcpCommand(preset.command ?? "npx");
    setMcpArgsText((preset.args ?? []).join(" "));
    setMcpUrl("");
    setMcpEnvPairs((preset.envKeys ?? []).map((k) => ({ key: k, value: "" })));
    setMcpHeaderPairs([]);
    setMcpEnabled(true);
    setTestResult(null);
    setPresetModalOpen(false);
    toast.info(`已填充预设「${preset.name}」，请按需补齐凭据后点击保存`);
  };

  const handleImportJson = async () => {
    try {
      const parsed = JSON.parse(jsonDraft) as Record<string, unknown>;
      const serversObj =
        parsed.mcpServers && typeof parsed.mcpServers === "object"
          ? (parsed.mcpServers as Record<string, Record<string, unknown>>)
          : (parsed as Record<string, Record<string, unknown>>);
      const entries = Object.entries(serversObj).filter(
        ([, val]) => Boolean(val && typeof val === "object")
      );
      if (entries.length === 0) {
        toast.warn("未识别到有效的 MCP Server 定义");
        return;
      }
      let importedCount = 0;
      let lastId = "";
      for (const [id, cfg] of entries) {
        const command = typeof cfg.command === "string" ? cfg.command : null;
        const url = typeof cfg.url === "string" ? cfg.url : null;
        const transport =
          typeof cfg.transport === "string"
            ? cfg.transport
            : url
            ? "http"
            : "stdio";
        const args = Array.isArray(cfg.args) ? cfg.args.map(String) : [];
        const env: Record<string, string> = {};
        if (cfg.env && typeof cfg.env === "object") {
          for (const [k, v] of Object.entries(cfg.env as Record<string, unknown>)) {
            env[k] = String(v ?? "");
          }
        }
        const headers: Record<string, string> = {};
        if (cfg.headers && typeof cfg.headers === "object") {
          for (const [k, v] of Object.entries(cfg.headers as Record<string, unknown>)) {
            headers[k] = String(v ?? "");
          }
        }
        const saved = await api.saveSharedMcp({
          id,
          name: typeof cfg.name === "string" ? cfg.name : id,
          description: typeof cfg.description === "string" ? cfg.description : "",
          transport,
          command,
          args,
          url,
          headers,
          env,
          enabled: true,
          tags: ["json-import"],
        });
        importedCount += 1;
        lastId = saved.id;
      }
      const next = await api.listSharedMcps();
      onUpdated(next);
      setIsNew(false);
      if (lastId) setSelectedId(lastId);
      setJsonImportOpen(false);
      toast.ok(`已成功导入 ${importedCount} 个 MCP 服务`);
    } catch (e) {
      toast.err(`JSON 解析或导入失败：${String(e)}`);
    }
  };

  const handleTestConnection = async () => {
    setTesting(true);
    setTestResult(null);
    try {
      const res = await api.testSharedMcp(buildInput());
      setTestResult(res);
      if (res.ok) toast.ok(res.message);
      else toast.warn(res.message);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setTesting(false);
    }
  };

  const handleSave = async () => {
    try {
      const saved = await api.saveSharedMcp(buildInput());
      const next = await api.listSharedMcps();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存 ${saved.id}`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleDelete = async () => {
    if (!selected) return;
    try {
      await api.deleteSharedMcp(selected.id);
      const next = await api.listSharedMcps();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      toast.ok(`已删除 ${selected.id}`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleScanLocal = async () => {
    try {
      const next = await api.scanLocalMcps();
      onUpdated(next);
      toast.info(`已同步本机 MCP，共 ${next.length} 个`);
    } catch (e) {
      toast.err(String(e));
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
  const isPluginMcp = !isNew && Boolean(selected?.source === "plugin" || selected?.plugin_id);
  const isReadonlyMcp = isCore || isPluginMcp;
  const kvPairs = mcpTransport === "stdio" ? mcpEnvPairs : mcpHeaderPairs;
  const setKvPairs = mcpTransport === "stdio" ? setMcpEnvPairs : setMcpHeaderPairs;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Plug size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">MCP 服务中心</h2>
          <Badge variant="neutral" className="zf-tabular">
            {mcps.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 170 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索 MCP..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button variant="secondary" size="sm" onClick={() => setPresetModalOpen(true)}>
            <Bookmark size={14} /> 常用预设
          </Button>
          <Button variant="secondary" size="sm" onClick={() => setJsonImportOpen(true)}>
            <Code2 size={13} /> JSON 导入
          </Button>
          <Button variant="secondary" size="sm" onClick={() => void handleScanLocal()}>
            <Download size={13} /> {isRemote ? "导入远端" : "扫描本机"}
          </Button>
          <Button variant="primary" size="sm" onClick={handleNew}>
            <Plus size={14} /> 新建
          </Button>
        </div>
      </div>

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
                        <Badge variant={m.enabled ? "ok" : "warn"}>
                          {m.source === "plugin" ? `插件 · ${m.plugin_id ?? ""}` : m.source}
                        </Badge>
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
              <PanelHeader
                title={isNew ? "新建 MCP 服务" : selected?.name ?? mcpId}
                actions={
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={testing || (!isCore && !mcpCommand.trim() && !mcpUrl.trim())}
                    onClick={() => void handleTestConnection()}
                  >
                    {testing ? <RefreshCw size={12} className="zf-spin" /> : <Wifi size={12} />}
                    {testing ? "探测中..." : "测试连接 & 探测 Tools"}
                  </Button>
                }
              />
              <PanelBody style={{ gap: 12 }}>
                {isPluginMcp && selected && (
                  <div className="zf-asset-readonly-banner">
                    <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                      <Lock size={13} style={{ flexShrink: 0 }} />
                      <span>
                        此 MCP 来自资产插件 <code className="zf-inline-code">{selected.plugin_id ?? "plugin"}</code>
                        （命名空间 <code className="zf-inline-code">{selected.id}</code>），随所属插件只读提供。
                      </span>
                    </div>
                  </div>
                )}
                {testResult && (
                  <Card
                    variant="subtle"
                    padding="sm"
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      borderColor: testResult.ok ? "var(--zf-ok-border)" : "var(--zf-err-border)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 6,
                          fontSize: "var(--zf-text-xs)",
                          fontWeight: 600,
                          color: testResult.ok ? "var(--zf-ok-fg)" : "var(--zf-err-fg)",
                        }}
                      >
                        {testResult.ok ? <CheckCircle2 size={14} /> : <XCircle size={14} />}
                        {testResult.message}
                      </span>
                      <Badge variant="neutral" mono>
                        {testResult.latency_ms}ms
                      </Badge>
                    </div>
                    {testResult.tools.length > 0 && (
                      <div className="zf-studio-toggle-chips">
                        {testResult.tools.slice(0, 16).map((t) => (
                          <Badge key={t.name} variant="info" mono>
                            {t.name}
                          </Badge>
                        ))}
                        {testResult.tools.length > 16 && (
                          <Badge variant="neutral">+{testResult.tools.length - 16} 更多</Badge>
                        )}
                      </div>
                    )}
                  </Card>
                )}

                <fieldset
                  disabled={isPluginMcp}
                  style={{ border: "none", padding: 0, margin: 0, minWidth: 0, display: "flex", flexDirection: "column", gap: 12 }}
                >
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
                  <Field label="传输协议">
                    <Select
                      value={mcpTransport}
                      disabled={isCore}
                      onChange={(e) => setMcpTransport(e.target.value)}
                    >
                      <option value="stdio">stdio（本地子进程）</option>
                      <option value="http">http (Streamable HTTP)</option>
                      <option value="sse">sse</option>
                    </Select>
                  </Field>
                  <Field label="简要描述">
                    <Input value={mcpDesc} onChange={(e) => setMcpDesc(e.target.value)} />
                  </Field>
                </div>

                {mcpTransport === "stdio" ? (
                  <div className="zf-form-grid-2">
                    <Field label="启动命令">
                      <Input
                        className="zf-mono"
                        disabled={isCore}
                        placeholder="npx"
                        value={mcpCommand}
                        onChange={(e) => setMcpCommand(e.target.value)}
                      />
                    </Field>
                    <Field label="命令参数">
                      <Input
                        className="zf-mono"
                        disabled={isCore}
                        placeholder="-y @modelcontextprotocol/server-github"
                        value={mcpArgsText}
                        onChange={(e) => setMcpArgsText(e.target.value)}
                      />
                    </Field>
                  </div>
                ) : (
                  <Field label="服务 URL">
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
                  启用该 MCP 服务
                </label>

                <Field label={mcpTransport === "stdio" ? "环境变量 (Env)" : "HTTP Headers"}>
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
                          onClick={() => setKvPairs((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          <Trash2 size={13} />
                        </Button>
                      </div>
                    ))}
                    <div>
                      <Button
                        variant="outline"
                        size="xs"
                        onClick={() => setKvPairs((prev) => [...prev, { key: "", value: "" }])}
                      >
                        <Plus size={12} /> 添加
                      </Button>
                    </div>
                  </div>
                </Field>
                </fieldset>
              </PanelBody>
              <PanelFooter>
                <div>
                  {!isNew && selected && !isReadonlyMcp && (
                    <Button variant="danger" size="sm" onClick={() => void handleDelete()}>
                      <Trash2 size={14} /> 删除
                    </Button>
                  )}
                </div>
                {!isPluginMcp && (
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={!mcpId.trim()}
                    onClick={() => void handleSave()}
                  >
                    <Save size={14} /> 保存
                  </Button>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>

      {/* 常用工程 MCP 预设库 */}
      <Modal
        open={presetModalOpen}
        onClose={() => setPresetModalOpen(false)}
        title="常用工程 MCP 预设"
        subtitle="选择预设后将自动填充命令与参数，按需补充凭据即可保存并测试连接"
        size="md"
      >
        <div className="zf-preset-grid">
          {MCP_PRESETS.map((p) => (
            <Card
              key={p.id}
              variant="interactive"
              padding="sm"
              onClick={() => applyPreset(p)}
              style={{ display: "flex", flexDirection: "column", gap: 6 }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                <strong style={{ fontSize: "var(--zf-text-sm)" }}>{p.name}</strong>
                <Badge variant="neutral" mono>
                  {p.transport}
                </Badge>
              </div>
              <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                {p.description}
              </div>
              <code className="zf-mono zf-truncate" style={{ fontSize: "10.5px", color: "var(--zf-text-faint)" }}>
                {p.command} {(p.args ?? []).join(" ")}
              </code>
            </Card>
          ))}
        </div>
      </Modal>

      {/* 标准 mcpServers JSON 导入 */}
      <Modal
        open={jsonImportOpen}
        onClose={() => setJsonImportOpen(false)}
        title="导入 mcpServers JSON"
        subtitle="支持直接粘贴 Claude Desktop / Cursor / Codex 的 mcpServers 配置片段"
        size="md"
        footer={
          <>
            <Button variant="ghost" onClick={() => setJsonImportOpen(false)}>
              取消
            </Button>
            <Button variant="primary" onClick={() => void handleImportJson()}>
              <Download size={13} /> 解析并导入
            </Button>
          </>
        }
      >
        <Textarea
          rows={12}
          className="zf-mono"
          value={jsonDraft}
          onChange={(e) => setJsonDraft(e.target.value)}
        />
      </Modal>
    </div>
  );
}

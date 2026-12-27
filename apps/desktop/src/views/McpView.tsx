import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bookmark,
  Check,
  CheckCircle2,
  Code2,
  Copy,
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
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import {
  Badge,
  Button,
  Card,
  Chip,
  ChipGroup,
  EmptyState,
  Field,
  Input,
  ListItem,
  Modal,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  Switch,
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
    description: "Issue、PR、代码检索与仓库操作",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-github"],
    envKeys: ["GITHUB_PERSONAL_ACCESS_TOKEN"],
  },
  {
    id: "playwright",
    name: "Playwright",
    description: "浏览器自动化测试与 DOM 验收",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@playwright/mcp@latest"],
  },
  {
    id: "postgres",
    name: "PostgreSQL",
    description: "数据库 Schema 探查与 SQL 诊断",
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
    name: "Context7",
    description: "检索最新框架与 SDK 官方文档",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@upstash/context7-mcp"],
  },
  {
    id: "memory",
    name: "Memory Graph",
    description: "跨会话结构化知识图谱记忆",
    transport: "stdio",
    command: "npx",
    args: ["-y", "@modelcontextprotocol/server-memory"],
  },
];

// JSON 配置示例仅作为占位提示，不预填为真实内容
const MCP_JSON_EXAMPLE = `{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-github"],
      "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "" }
    }
  }
}`;

function serializeSingleServerJson(input: SharedMcpInput): string {
  const entry: Record<string, unknown> = {};
  if (input.transport === "stdio") {
    entry.command = input.command ?? "";
    entry.args = input.args;
    if (Object.keys(input.env).length > 0) entry.env = input.env;
  } else {
    entry.transport = input.transport;
    entry.url = input.url ?? "";
    if (Object.keys(input.headers).length > 0) entry.headers = input.headers;
  }
  const key = input.id.trim() || "my-server";
  return JSON.stringify({ mcpServers: { [key]: entry } }, null, 2);
}

function serverToInput(server: SharedMcpServer): SharedMcpInput {
  return {
    id: server.id,
    name: server.name,
    description: server.description,
    transport: server.transport,
    command: server.command,
    args: server.args,
    url: server.url,
    headers: server.headers,
    env: server.env,
    enabled: server.enabled,
    tags: server.tags,
  };
}

/** MCP 配置中心：列表即时启停开关 + 表单/JSON 双向编辑 + 工具探测清单。 */
export function McpView({ mcps, onUpdated, isRemote = false }: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(mcps[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [editorMode, setEditorMode] = useState<"form" | "json">("form");
  const [jsonEditorDraft, setJsonEditorDraft] = useState("");
  const [jsonCopied, setJsonCopied] = useState(false);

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

  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);
  const [testResultsById, setTestResultsById] = useState<Record<string, McpTestResult>>({});
  const [toolFilter, setToolFilter] = useState("");
  const [presetModalOpen, setPresetModalOpen] = useState(false);
  const [jsonImportOpen, setJsonImportOpen] = useState(false);
  const [jsonDraft, setJsonDraft] = useState("");

  const selected = !isNew
    ? mcps.find((m) => m.id === selectedId) ?? mcps[0] ?? null
    : null;

  const editorModeRef = useRef(editorMode);
  editorModeRef.current = editorMode;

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
    setToolFilter("");
    // JSON 模式下切换选中卡片时，按当前卡片重建 JSON，避免仍显示上一张卡片的配置
    if (editorModeRef.current === "json") {
      setJsonEditorDraft(serializeSingleServerJson(serverToInput(selected)));
    }
  }, [selected?.id, selected?.updated_at, isNew]);

  const buildInput = useCallback((): SharedMcpInput => {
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
  }, [mcpId, mcpName, mcpDesc, mcpTransport, mcpCommand, mcpArgsText, mcpUrl, mcpEnvPairs, mcpHeaderPairs, mcpEnabled]);

  // 切换到 JSON 编辑模式时按当前表单生成标准配置片段；新建且未填写 ID 时留空展示示例占位
  useEffect(() => {
    if (editorMode !== "json") return;
    const input = buildInput();
    setJsonEditorDraft(isNew && !input.id.trim() ? "" : serializeSingleServerJson(input));
  }, [editorMode]);

  const handleToggleEnabled = async (m: SharedMcpServer) => {
    if (m.id === "zeroflow-ui" || m.id === "zeroflow-core" || m.source === "plugin" || m.plugin_id) return;
    setTogglingId(m.id);
    try {
      const updated = await api.saveSharedMcp({
        id: m.id,
        name: m.name,
        description: m.description,
        transport: m.transport,
        command: m.command ?? null,
        args: m.args,
        url: m.url ?? null,
        headers: m.headers,
        env: m.env,
        enabled: !m.enabled,
        tags: m.tags,
      });
      const next = await api.listSharedMcps();
      onUpdated(next);
      if (selected?.id === updated.id) setMcpEnabled(updated.enabled);
      toast.ok(`${updated.name} · ${updated.enabled ? t("common.enabled") : t("common.disabled")}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setTogglingId(null);
    }
  };

  const handleApplyJsonToForm = () => {
    if (!jsonEditorDraft.trim()) {
      toast.warn("请先填写或粘贴 mcpServers JSON 配置");
      return;
    }
    try {
      const parsed = JSON.parse(jsonEditorDraft) as Record<string, unknown>;
      const serversObj =
        parsed.mcpServers && typeof parsed.mcpServers === "object"
          ? (parsed.mcpServers as Record<string, Record<string, unknown>>)
          : (parsed as Record<string, Record<string, unknown>>);
      const firstEntry = Object.entries(serversObj).find(
        ([, val]) => Boolean(val && typeof val === "object")
      );
      if (!firstEntry) {
        toast.warn("未识别到有效的 MCP Server JSON 定义");
        return;
      }
      const [id, cfg] = firstEntry;
      const command = typeof cfg.command === "string" ? cfg.command : "";
      const url = typeof cfg.url === "string" ? cfg.url : "";
      const transport =
        typeof cfg.transport === "string" ? cfg.transport : url ? "http" : "stdio";
      const args = Array.isArray(cfg.args) ? cfg.args.map(String) : [];
      const env =
        cfg.env && typeof cfg.env === "object"
          ? Object.entries(cfg.env as Record<string, unknown>).map(([key, value]) => ({
              key,
              value: String(value ?? ""),
            }))
          : [];
      const headers =
        cfg.headers && typeof cfg.headers === "object"
          ? Object.entries(cfg.headers as Record<string, unknown>).map(([key, value]) => ({
              key,
              value: String(value ?? ""),
            }))
          : [];

      if (isNew) setMcpId(id);
      if (typeof cfg.name === "string") setMcpName(cfg.name);
      if (typeof cfg.description === "string") setMcpDesc(cfg.description);
      setMcpTransport(transport);
      setMcpCommand(command);
      setMcpArgsText(args.join(" "));
      setMcpUrl(url);
      setMcpEnvPairs(env);
      setMcpHeaderPairs(headers);
      toast.ok("已同步 JSON 到表单");
    } catch (e) {
      toast.err(`JSON 解析失败：${String(e)}`);
    }
  };

  const handleCopyJson = async () => {
    try {
      const payload =
        editorMode === "json" && jsonEditorDraft.trim()
          ? jsonEditorDraft
          : serializeSingleServerJson(buildInput());
      await navigator.clipboard.writeText(payload);
      setJsonCopied(true);
      window.setTimeout(() => setJsonCopied(false), 1400);
    } catch {
      // ignore clipboard errors
    }
  };

  const handleNew = () => {
    setIsNew(true);
    setEditorMode("form");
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

  const applyPreset = (preset: (typeof MCP_PRESETS)[number]) => {
    setIsNew(true);
    setEditorMode("form");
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
    setPresetModalOpen(false);
    toast.info(`已填充预设「${preset.name}」`);
  };

  const handleImportJson = async () => {
    if (!jsonDraft.trim()) {
      toast.warn("请粘贴 mcpServers JSON 配置");
      return;
    }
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
          typeof cfg.transport === "string" ? cfg.transport : url ? "http" : "stdio";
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
      setJsonDraft("");
      toast.ok(`已导入 ${importedCount} 个 MCP`);
    } catch (e) {
      toast.err(`JSON 解析或导入失败：${String(e)}`);
    }
  };

  const handleTestConnection = async () => {
    const input = buildInput();
    setTesting(true);
    try {
      const res = await api.testSharedMcp(input);
      setTestResultsById((prev) => ({ ...prev, [input.id || "__draft__"]: res }));
      if (res.ok) toast.ok(res.message);
      else toast.warn(res.message);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setTesting(false);
    }
  };

  const handleSave = useCallback(async () => {
    const input = buildInput();
    if (!input.id) return;
    try {
      const saved = await api.saveSharedMcp(input);
      const next = await api.listSharedMcps();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存 ${saved.id}`);
    } catch (e) {
      toast.err(String(e));
    }
  }, [buildInput, onUpdated]);

  const isCore = mcpId === "zeroflow-ui" || mcpId === "zeroflow-core";
  const isPluginMcp = !isNew && Boolean(selected?.source === "plugin" || selected?.plugin_id);
  const isReadonlyMcp = isCore || isPluginMcp;

  // 支持 ⌘S / Ctrl+S 快捷保存
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (isPluginMcp) return;
      if (matchesShortcut(e, "mcpSave")) {
        e.preventDefault();
        void handleSave();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isPluginMcp, handleSave]);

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
      toast.info(`已同步 MCP，共 ${next.length} 个`);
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

  const activeTestResult = testResultsById[mcpId.trim() || "__draft__"] ?? null;
  const filteredTools = useMemo(() => {
    if (!activeTestResult) return [];
    const q = toolFilter.trim().toLowerCase();
    if (!q) return activeTestResult.tools;
    return activeTestResult.tools.filter(
      (tool) =>
        tool.name.toLowerCase().includes(q) ||
        (tool.description ?? "").toLowerCase().includes(q)
    );
  }, [activeTestResult, toolFilter]);

  const kvPairs = mcpTransport === "stdio" ? mcpEnvPairs : mcpHeaderPairs;
  const setKvPairs = mcpTransport === "stdio" ? setMcpEnvPairs : setMcpHeaderPairs;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-config-split">
        {/* 左侧控制面：列表内直接提供状态指示与即时启停开关 */}
        <Panel>
          <PanelHeader
            title={t("mcp.listTitle")}
            icon={<Plug size={14} strokeWidth={1.5} />}
            actions={
              <Button variant="primary" size="sm" onClick={handleNew}>
                <Plus size={13} strokeWidth={1.5} /> {t("mcp.new")}
              </Button>
            }
          />
          <PanelBody style={{ gap: 8 }}>
            <Input
              leftIcon={<Search size={14} strokeWidth={1.5} />}
              placeholder={t("mcp.searchPlaceholder")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <div style={{ display: "flex", alignItems: "center", gap: 4, flexWrap: "wrap" }}>
              <Button
                variant="ghost"
                size="xs"
                onClick={() => setPresetModalOpen(true)}
              >
                <Bookmark size={12} strokeWidth={1.5} /> {t("mcp.presets")}
              </Button>
              <Button
                variant="ghost"
                size="xs"
                onClick={() => setJsonImportOpen(true)}
              >
                <Code2 size={12} strokeWidth={1.5} /> {t("mcp.importJson")}
              </Button>
              <Button
                variant="ghost"
                size="xs"
                onClick={() => void handleScanLocal()}
              >
                <Download size={12} strokeWidth={1.5} /> {isRemote ? "Sync remote" : t("mcp.scan")}
              </Button>
            </div>
            {filtered.length === 0 ? (
              <EmptyState icon={<Plug size={18} strokeWidth={1.5} />} title={t("mcp.empty")} />
            ) : (
              <div className="zf-agent-list">
                {filtered.map((m) => {
                  const active = !isNew && selected?.id === m.id;
                  const locked = m.id === "zeroflow-ui" || m.id === "zeroflow-core" || m.source === "plugin" || Boolean(m.plugin_id);
                  const testRes = testResultsById[m.id];
                  const dotTone = testRes
                    ? testRes.ok
                      ? "is-ok"
                      : "is-err"
                    : m.enabled
                    ? "is-ok"
                    : "is-off";
                  return (
                    <ListItem
                      key={m.id}
                      bordered
                      selected={active}
                      muted={!m.enabled}
                      onClick={() => {
                        setIsNew(false);
                        setSelectedId(m.id);
                      }}
                      leading={<span className={`zf-status-dot ${dotTone}`} aria-hidden="true" />}
                      title={m.name}
                      subtitle={
                        <span className="zf-mono">
                          {m.id} · {m.transport}
                          {testRes?.ok ? ` · ${testRes.tools.length} tools` : ""}
                        </span>
                      }
                      trailing={
                        locked ? (
                          <Badge variant="neutral">
                            {m.id === "zeroflow-ui" || m.id === "zeroflow-core" ? t("mcp.coreLocked") : m.plugin_id ?? "Plugin"}
                          </Badge>
                        ) : (
                          <Switch
                            checked={m.enabled}
                            disabled={togglingId === m.id}
                            ariaLabel={t("mcp.enableToggle")}
                            onChange={() => void handleToggleEnabled(m)}
                          />
                        )
                      }
                    />
                  );
                })}
              </div>
            )}

            {/* 精简精选快捷接入入口 */}
            <ChipGroup label={t("mcp.quickInstall")}>
              {MCP_PRESETS.slice(0, 4).map((preset) => (
                <Chip
                  key={preset.id}
                  icon={<Plus size={11} strokeWidth={1.6} />}
                  onClick={() => applyPreset(preset)}
                >
                  {preset.name}
                </Chip>
              ))}
            </ChipGroup>
          </PanelBody>
        </Panel>

        {/* 右侧：可视化表单 ↔ 标准 JSON 双向配置 + 工具探测结果 */}
        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<Plug size={18} strokeWidth={1.5} />} title={t("mcp.newTitle")} />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={isNew ? t("mcp.newTitle") : selected?.name ?? mcpId}
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    <SegmentedControl<"form" | "json">
                      value={editorMode}
                      onChange={setEditorMode}
                      options={[
                        { value: "form", label: t("mcp.tabForm") },
                        { value: "json", label: t("mcp.tabJson"), icon: <Code2 size={12} strokeWidth={1.5} /> },
                      ]}
                    />
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={testing || (!isCore && !mcpCommand.trim() && !mcpUrl.trim())}
                      onClick={() => void handleTestConnection()}
                    >
                      {testing ? (
                        <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
                      ) : (
                        <Wifi size={13} strokeWidth={1.5} />
                      )}
                      {testing ? t("mcp.testing") : t("mcp.testConnection")}
                    </Button>
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {isPluginMcp && selected && (
                  <NoticeBanner tone="neutral" icon={<Lock size={14} strokeWidth={1.5} />}>
                    {selected.plugin_id ?? "plugin"} · {t("common.readonly")}
                  </NoticeBanner>
                )}

                {editorMode === "json" ? (
                  <div style={{ display: "flex", flexDirection: "column", gap: 8, flex: 1, minHeight: 240 }}>
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                      <span className="zf-text-xs zf-text-muted">mcpServers JSON</span>
                      <div style={{ display: "inline-flex", gap: 6 }}>
                        <Button
                          variant="ghost"
                          size="sm"
                          disabled={!jsonEditorDraft.trim()}
                          onClick={() => void handleCopyJson()}
                        >
                          {jsonCopied ? <Check size={13} strokeWidth={1.5} /> : <Copy size={13} strokeWidth={1.5} />}
                          {jsonCopied ? t("common.copied") : t("mcp.copyJson")}
                        </Button>
                        {!isReadonlyMcp && (
                          <Button variant="secondary" size="sm" onClick={handleApplyJsonToForm}>
                            {t("mcp.applyJson")}
                          </Button>
                        )}
                      </div>
                    </div>
                    <Textarea
                      className="zf-mono"
                      style={{ flex: 1, minHeight: 240, fontSize: 12.5, lineHeight: 1.55 }}
                      readOnly={isReadonlyMcp}
                      placeholder={MCP_JSON_EXAMPLE}
                      value={jsonEditorDraft}
                      onChange={(e) => setJsonEditorDraft(e.target.value)}
                    />
                  </div>
                ) : (
                  <fieldset
                    disabled={isPluginMcp}
                    style={{
                      border: "none",
                      padding: 0,
                      margin: 0,
                      minWidth: 0,
                      display: "flex",
                      flexDirection: "column",
                      gap: 12,
                    }}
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
                      <Field label={t("agents.name")}>
                        <Input value={mcpName} onChange={(e) => setMcpName(e.target.value)} />
                      </Field>
                    </div>

                    <div className="zf-form-grid-2">
                      <Field label={t("mcp.transport")}>
                        <Select
                          value={mcpTransport}
                          disabled={isCore}
                          onChange={(e) => setMcpTransport(e.target.value)}
                        >
                          <option value="stdio">stdio</option>
                          <option value="http">http (Streamable HTTP)</option>
                          <option value="sse">sse</option>
                        </Select>
                      </Field>
                      <Field label={t("mcp.desc")}>
                        <Input value={mcpDesc} onChange={(e) => setMcpDesc(e.target.value)} />
                      </Field>
                    </div>

                    {mcpTransport === "stdio" ? (
                      <div className="zf-form-grid-2">
                        <Field label={t("mcp.command")}>
                          <Input
                            className="zf-mono"
                            disabled={isCore}
                            placeholder="npx"
                            value={mcpCommand}
                            onChange={(e) => setMcpCommand(e.target.value)}
                          />
                        </Field>
                        <Field label={t("mcp.args")}>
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
                      <Field label={t("mcp.url")}>
                        <Input
                          className="zf-mono"
                          placeholder="https://example.com/mcp"
                          value={mcpUrl}
                          onChange={(e) => setMcpUrl(e.target.value)}
                        />
                      </Field>
                    )}

                    <Field label={mcpTransport === "stdio" ? t("mcp.envVars") : t("mcp.headers")}>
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
                              title="删除条目"
                              aria-label="删除条目"
                              onClick={() => setKvPairs((prev) => prev.filter((_, i) => i !== idx))}
                            >
                              <Trash2 size={13} strokeWidth={1.5} />
                            </Button>
                          </div>
                        ))}
                        <div>
                          <Button
                            variant="outline"
                            size="sm"
                            onClick={() => setKvPairs((prev) => [...prev, { key: "", value: "" }])}
                          >
                            <Plus size={13} strokeWidth={1.5} /> {t("common.add")}
                          </Button>
                        </div>
                      </div>
                    </Field>
                  </fieldset>
                )}

                {/* 结构化 Tools 探测结果面板 */}
                {activeTestResult && (
                  <Card
                    variant="subtle"
                    tone={activeTestResult.ok ? "ok" : "err"}
                    padding="sm"
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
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
                          color: activeTestResult.ok ? "var(--zf-ok-fg)" : "var(--zf-err-fg)",
                        }}
                      >
                        {activeTestResult.ok ? <CheckCircle2 size={14} /> : <XCircle size={14} />}
                        {activeTestResult.message}
                      </span>
                      <Badge variant="neutral" mono>
                        {activeTestResult.latency_ms}ms
                      </Badge>
                    </div>

                    {activeTestResult.tools.length > 0 && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                          <span className="zf-text-2xs zf-text-muted">
                            {t("mcp.discoveredTools", { count: activeTestResult.tools.length })}
                          </span>
                          {activeTestResult.tools.length > 6 && (
                            <div style={{ width: 160 }}>
                              <Input
                                leftIcon={<Search size={12} strokeWidth={1.5} />}
                                placeholder={t("mcp.filterTools")}
                                value={toolFilter}
                                onChange={(e) => setToolFilter(e.target.value)}
                              />
                            </div>
                          )}
                        </div>
                        <div className="zf-mcp-tools-list">
                          {filteredTools.map((tool) => (
                            <Card
                              key={tool.name}
                              variant="subtle"
                              padding="xs"
                              radius="sm"
                              className="zf-mcp-tool-row"
                            >
                              <code className="zf-mono zf-mcp-tool-name">{tool.name}</code>
                              {tool.description && (
                                <span className="zf-mcp-tool-desc">{tool.description}</span>
                              )}
                            </Card>
                          ))}
                        </div>
                      </div>
                    )}
                  </Card>
                )}
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected && !isReadonlyMcp && (
                    <Button variant="danger" size="md" onClick={() => void handleDelete()}>
                      <Trash2 size={14} strokeWidth={1.5} /> {t("common.delete")}
                    </Button>
                  )}
                  {!isPluginMcp && (
                    <span className="zf-text-2xs zf-text-faint">{formatShortcut("mcpSave")}</span>
                  )}
                </div>
                {!isPluginMcp && (
                  <Button
                    variant="primary"
                    size="md"
                    disabled={!mcpId.trim()}
                    onClick={() => void handleSave()}
                  >
                    <Save size={14} strokeWidth={1.5} /> {t("common.save")}
                  </Button>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>

      {/* 精选预设库 */}
      <Modal
        open={presetModalOpen}
        onClose={() => setPresetModalOpen(false)}
        title={t("mcp.presets")}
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
              <code className="zf-mono zf-truncate" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-faint)" }}>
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
        title={t("mcp.importJson")}
        size="md"
        footer={
          <>
            <Button variant="ghost" size="md" onClick={() => setJsonImportOpen(false)}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={!jsonDraft.trim()}
              onClick={() => void handleImportJson()}
            >
              <Download size={14} strokeWidth={1.5} /> {t("mcp.importJson")}
            </Button>
          </>
        }
      >
        <Textarea
          rows={12}
          className="zf-mono"
          placeholder={MCP_JSON_EXAMPLE}
          value={jsonDraft}
          onChange={(e) => setJsonDraft(e.target.value)}
        />
      </Modal>
    </div>
  );
}

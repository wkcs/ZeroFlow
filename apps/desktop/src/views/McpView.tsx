import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bookmark,
  Check,
  CheckCircle2,
  Code2,
  Copy,
  Download,
  FileJson,
  Lock,
  Package,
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
  HostScopeBar,
  RemoteHostOfflineState,
} from "../components/remote/HostScopeBar";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../stores/hostStore";
import { AssetListPane } from "../components/config/AssetListPane";
import { ResizableConfigSplit } from "../components/config/ResizableConfigSplit";
import {
  getLocalSourceShortLabel,
  getMcpOrigin,
  getOriginBadgeVariant,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
import { splitNamespacedId } from "../components/studio/studioModel";
import { useI18n } from "../i18n";
import { matchesShortcut } from "../platform";
import {
  Badge,
  Button,
  Card,
  Chip,
  ChipGroup,
  EmptyState,
  Field,
  Input,
  Kbd,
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
import type { HostId, McpTestResult, SharedMcpInput, SharedMcpServer } from "../types";

interface Props {
  mcps: SharedMcpServer[];
  onUpdated: (next: SharedMcpServer[]) => void;
  isRemote?: boolean;
  initialQuery?: string;
  initialOriginFilter?: AssetOriginFilter;
  onInspectPlugin?: (pluginId: string) => void;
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

/** MCP 配置中心：统一四层来源分组 + 列表即时启停开关 + 表单/JSON 双向编辑 + 工具探测清单。 */
export function McpView({
  mcps,
  onUpdated,
  isRemote = false,
  initialQuery = "",
  initialOriginFilter = "all",
  onInspectPlugin,
}: Props) {
  const { t } = useI18n();
  const { statuses } = useHostStore();
  const [scopedHostId, setScopedHostId] = useState<HostId>(LOCAL_HOST_ID);
  const [remoteMcps, setRemoteMcps] = useState<SharedMcpServer[]>([]);
  const [loadingRemote, setLoadingRemote] = useState(false);
  const activeHostIdRef = useRef<HostId>(scopedHostId);
  const hostScopeGenRef = useRef(0);
  const loadReqSeqRef = useRef(0);
  activeHostIdRef.current = scopedHostId;

  const isRemoteScope = scopedHostId !== LOCAL_HOST_ID;
  const isScopedOnline = useMemo(() => {
    if (!isRemoteScope) return true;
    const st = statuses[scopedHostId] ?? makeDisconnectedHostStatus(scopedHostId);
    return st.phase === "connected";
  }, [isRemoteScope, scopedHostId, statuses]);
  const effectiveIsRemote = isRemote || isRemoteScope;
  const visibleMcps = isRemoteScope ? remoteMcps : mcps;

  const [query, setQuery] = useState(initialQuery);
  const [originFilter, setOriginFilter] = useState<AssetOriginFilter>(initialOriginFilter);
  const [selectedId, setSelectedId] = useState<string>(mcps[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [editorMode, setEditorMode] = useState<"form" | "json">("form");
  const [jsonEditorDraft, setJsonEditorDraft] = useState("");
  const [jsonCopied, setJsonCopied] = useState(false);

  const applyScopedList = useCallback(
    (targetHostId: HostId, next: SharedMcpServer[]) => {
      if (targetHostId === LOCAL_HOST_ID) {
        onUpdated(next);
      } else {
        setRemoteMcps(next);
      }
    },
    [onUpdated]
  );

  // 切换主机时递增代际并清空上一台主机的缓存、草稿与测试结果
  const handleSelectScopeHost = useCallback((nextHostId: HostId) => {
    if (nextHostId === activeHostIdRef.current) return;
    hostScopeGenRef.current += 1;
    activeHostIdRef.current = nextHostId;
    setScopedHostId(nextHostId);
    setRemoteMcps([]);
    setLoadingRemote(false);
    setIsNew(false);
    setSelectedId("");
    setTogglingId(null);
    setTesting(false);
    setTestResultsById({});
    setJsonImportOpen(false);
    setJsonDraft("");
    setJsonEditorDraft("");
    setMcpId("");
    setMcpName("");
    setMcpDesc("");
    setMcpCommand("");
    setMcpArgsText("");
    setMcpUrl("");
    setMcpEnvPairs([]);
    setMcpHeaderPairs([]);
    setMcpEnabled(true);
  }, []);

  const loadScopedMcps = useCallback(
    async (targetHostId: HostId) => {
      const scopeGen = hostScopeGenRef.current;
      const seq = ++loadReqSeqRef.current;
      if (targetHostId !== LOCAL_HOST_ID) {
        setLoadingRemote(true);
      }
      try {
        const list = await api.forHost(targetHostId).listSharedMcps();
        if (
          activeHostIdRef.current !== targetHostId ||
          hostScopeGenRef.current !== scopeGen ||
          loadReqSeqRef.current !== seq
        ) {
          return;
        }
        applyScopedList(targetHostId, list);
      } catch (e) {
        if (
          activeHostIdRef.current === targetHostId &&
          hostScopeGenRef.current === scopeGen &&
          loadReqSeqRef.current === seq
        ) {
          toast.err(`加载 MCP 配置失败：${String(e)}`);
        }
      } finally {
        if (
          activeHostIdRef.current === targetHostId &&
          hostScopeGenRef.current === scopeGen &&
          loadReqSeqRef.current === seq
        ) {
          setLoadingRemote(false);
        }
      }
    },
    [applyScopedList]
  );

  // 远端主机在线时自动拉取；离线时立即清空远端列表与操作态防误改
  useEffect(() => {
    if (!isRemoteScope) return;
    if (!isScopedOnline) {
      hostScopeGenRef.current += 1;
      setRemoteMcps([]);
      setLoadingRemote(false);
      setTogglingId(null);
      setTesting(false);
      setJsonImportOpen(false);
      return;
    }
    void loadScopedMcps(scopedHostId);
  }, [isRemoteScope, isScopedOnline, scopedHostId, loadScopedMcps]);

  useEffect(() => {
    if (initialQuery) setQuery(initialQuery);
  }, [initialQuery]);

  useEffect(() => {
    if (initialOriginFilter !== "all") setOriginFilter(initialOriginFilter);
  }, [initialOriginFilter]);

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
    ? visibleMcps.find((m) => m.id === selectedId) ?? visibleMcps[0] ?? null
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
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setTogglingId(m.id);
    try {
      const hostApi = api.forHost(targetHostId);
      const updated = await hostApi.saveSharedMcp({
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
      const next = await hostApi.listSharedMcps();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      if (selected?.id === updated.id) setMcpEnabled(updated.enabled);
      toast.ok(`${updated.name} · ${updated.enabled ? t("common.enabled") : t("common.disabled")}`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setTogglingId(null);
      }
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
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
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
      const hostApi = api.forHost(targetHostId);
      let importedCount = 0;
      let lastId = "";
      for (const [id, cfg] of entries) {
        // 每次迭代前校验作用域与代际，防止切机或掉线后继续向旧主机写入
        if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) {
          return;
        }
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
        const saved = await hostApi.saveSharedMcp({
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
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      const next = await hostApi.listSharedMcps();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      setIsNew(false);
      if (lastId) setSelectedId(lastId);
      setJsonImportOpen(false);
      setJsonDraft("");
      toast.ok(`已导入 ${importedCount} 个 MCP`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`JSON 解析或导入失败：${String(e)}`);
      }
    }
  };

  const handleTestConnection = async () => {
    const input = buildInput();
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setTesting(true);
    try {
      const res = await api.forHost(targetHostId).testSharedMcp(input);
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      setTestResultsById((prev) => ({ ...prev, [input.id || "__draft__"]: res }));
      if (res.ok) toast.ok(res.message);
      else toast.warn(res.message);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setTesting(false);
      }
    }
  };

  const handleSave = useCallback(async () => {
    const input = buildInput();
    if (!input.id) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    try {
      const hostApi = api.forHost(targetHostId);
      const saved = await hostApi.saveSharedMcp(input);
      const next = await hostApi.listSharedMcps();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存 ${saved.id}`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    }
  }, [buildInput, applyScopedList]);

  const selectedOrigin = !isNew && selected ? getMcpOrigin(selected) : "custom";
  const selectedPluginId = selected ? resolveAssetPluginId(selected.id, selected.plugin_id) : null;
  const isCore = !isNew && selectedOrigin === "builtin";
  const isPluginMcp = !isNew && selectedOrigin === "plugin";
  const isReadonlyMcp = !isNew && selected !== null && isReadonlyOrigin(selectedOrigin);

  const originLabels = useMemo<AssetOriginLabels>(
    () => ({
      all: t("assets.originAll"),
      custom: t("assets.originCustom"),
      local: t("assets.originLocal"),
      plugin: t("assets.originPlugin"),
      builtin: t("assets.originBuiltin"),
    }),
    [t]
  );

  const handleForkMcp = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
    setIsNew(true);
    setEditorMode("form");
    setMcpId(`${baseSlug}-custom`);
    setMcpName(`${selected.name} (自定义)`);
    setMcpDesc(selected.description);
    setMcpTransport(selected.transport);
    setMcpCommand(selected.command ?? "");
    setMcpArgsText(selected.args.join(" "));
    setMcpUrl(selected.url ?? "");
    setMcpEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
    setMcpHeaderPairs(Object.entries(selected.headers).map(([key, value]) => ({ key, value })));
    setMcpEnabled(true);
    toast.info(`已基于「${selected.id}」创建自定义 MCP 草稿，请确认 ID 后保存`);
  };

  // 支持 ⌘S / Ctrl+S 快捷保存
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!isScopedOnline || isReadonlyMcp) return;
      if (matchesShortcut(e, "mcpSave")) {
        e.preventDefault();
        void handleSave();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isScopedOnline, isReadonlyMcp, handleSave]);

  const handleDelete = async () => {
    if (!selected || isReadonlyMcp) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    try {
      const hostApi = api.forHost(targetHostId);
      await hostApi.deleteSharedMcp(selected.id);
      const next = await hostApi.listSharedMcps();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      setSelectedId(next[0]?.id ?? "");
      toast.ok(`已删除 ${selected.id}`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    }
  };

  const handleScanLocal = async () => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    try {
      const next = await api.forHost(targetHostId).scanLocalMcps();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      toast.info(`已同步 MCP，共 ${next.length} 个`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    }
  };

  const matchesMcpQuery = useCallback(
    (m: SharedMcpServer, q: string) =>
      m.id.toLowerCase().includes(q) ||
      m.name.toLowerCase().includes(q) ||
      m.description.toLowerCase().includes(q) ||
      (m.plugin_id ?? "").toLowerCase().includes(q),
    []
  );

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
      <HostScopeBar
        selectedHostId={scopedHostId}
        onSelectHost={handleSelectScopeHost}
        copyConfigKind="mcp"
        onCopied={() => void loadScopedMcps(scopedHostId)}
      />

      {isRemoteScope && !isScopedOnline ? (
        <RemoteHostOfflineState hostId={scopedHostId} resourceLabel="MCP 服务配置" />
      ) : (
        <ResizableConfigSplit
          storageKey="zf.assets.mcp.leftPaneWidth"
          ariaLabel="调整 MCP 列表与编辑区宽度"
        >
          {/* 左侧统一四层来源分组控制面 */}
          <AssetListPane
            title={t("mcp.listTitle")}
            icon={<Plug size={14} strokeWidth={1.5} />}
            headerActions={
              <div style={{ display: "inline-flex", gap: 4 }}>
                <Button
                  variant="ghost"
                  size="icon"
                  disabled={loadingRemote}
                  title={effectiveIsRemote ? "同步远端 MCP" : t("mcp.scan")}
                  aria-label={effectiveIsRemote ? "同步远端 MCP" : t("mcp.scan")}
                  onClick={() => void handleScanLocal()}
                >
                  <RefreshCw
                    size={13}
                    strokeWidth={1.5}
                    className={loadingRemote ? "zf-spin" : ""}
                  />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  title={t("mcp.importJson")}
                  aria-label={t("mcp.importJson")}
                  onClick={() => setJsonImportOpen(true)}
                >
                  <FileJson size={13} strokeWidth={1.5} />
                </Button>
                <Button variant="primary" size="sm" onClick={handleNew}>
                  <Plus size={13} strokeWidth={1.5} /> {t("mcp.new")}
                </Button>
              </div>
            }
            items={visibleMcps}
          query={query}
          onQueryChange={setQuery}
          searchPlaceholder={t("mcp.searchPlaceholder")}
          matchesQuery={matchesMcpQuery}
          originFilter={originFilter}
          onOriginFilterChange={setOriginFilter}
          getOrigin={getMcpOrigin}
          getPluginId={(m) => resolveAssetPluginId(m.id, m.plugin_id)}
          originLabels={originLabels}
          emptyIcon={<Plug size={18} strokeWidth={1.5} />}
          emptyTitle={t("mcp.empty")}
          renderItem={(m, origin) => {
            const active = !isNew && selected?.id === m.id;
            const locked = isReadonlyOrigin(origin);
            const localShort = origin === "local" ? getLocalSourceShortLabel(m.source) : null;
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
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}>
                    {renderNamespacedId(m.id)}
                    <span className="zf-mono">· {m.transport}</span>
                    {localShort && <span>· {localShort}</span>}
                    {testRes?.ok && <span className="zf-mono">· {testRes.tools.length} tools</span>}
                  </span>
                }
                trailing={
                  locked ? (
                    <Lock size={12} strokeWidth={1.6} style={{ color: "var(--zf-text-faint)" }} />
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
          }}
        />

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
                    {!isNew && selected && (
                      <Badge variant={getOriginBadgeVariant(selectedOrigin)}>
                        {isReadonlyMcp && <Lock size={10} strokeWidth={1.5} />}{" "}
                        {isPluginMcp && selectedPluginId
                          ? `${originLabels.plugin} · ${selectedPluginId}`
                          : originLabels[selectedOrigin]}
                      </Badge>
                    )}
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
                {isReadonlyMcp && selected && (
                  <NoticeBanner
                    tone="neutral"
                    icon={<Lock size={14} strokeWidth={1.5} />}
                    action={
                      isPluginMcp && selectedPluginId && onInspectPlugin ? (
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => onInspectPlugin(selectedPluginId)}
                        >
                          <Package size={12} strokeWidth={1.5} /> {t("assets.viewPackage")}
                        </Button>
                      ) : undefined
                    }
                  >
                    {isPluginMcp
                      ? t("assets.readonlyPluginHint", { plugin: selectedPluginId ?? "plugin" })
                      : t("assets.readonlyBuiltinHint")}
                  </NoticeBanner>
                )}

                {isNew && (
                  <ChipGroup label={t("mcp.presets")} ariaLabel={t("mcp.presets")}>
                    {MCP_PRESETS.slice(0, 4).map((preset) => (
                      <Chip
                        key={preset.id}
                        active={mcpId === preset.id}
                        onClick={() => applyPreset(preset)}
                      >
                        {preset.name}
                      </Chip>
                    ))}
                    <Chip
                      icon={<Bookmark size={11} strokeWidth={1.5} />}
                      onClick={() => setPresetModalOpen(true)}
                    >
                      更多…
                    </Chip>
                  </ChipGroup>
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
                    disabled={isReadonlyMcp}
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
                  {isReadonlyMcp ? (
                    <span className="zf-text-xs zf-text-muted">
                      {isCore ? t("mcp.coreLocked") : t("common.readonly")}
                    </span>
                  ) : null}
                </div>
                {isReadonlyMcp ? (
                  isPluginMcp ? (
                    <Button variant="primary" size="md" onClick={handleForkMcp}>
                      <Copy size={14} strokeWidth={1.5} /> {t("assets.forkCopy")}
                    </Button>
                  ) : null
                ) : (
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    {isNew && (
                      <Button variant="ghost" size="md" onClick={() => setIsNew(false)}>
                        {t("common.cancel")}
                      </Button>
                    )}
                    <Button
                      variant="primary"
                      size="md"
                      disabled={!mcpId.trim()}
                      onClick={() => void handleSave()}
                    >
                      <Save size={14} strokeWidth={1.5} /> {t("common.save")}
                      <Kbd shortcut="mcpSave" />
                    </Button>
                  </div>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </ResizableConfigSplit>
      )}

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

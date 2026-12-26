import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import yaml from "js-yaml";
import {
  Bot,
  Copy,
  Download,
  FileCode2,
  FileInput,
  FileText,
  FolderInput,
  FolderTree,
  GitBranch,
  Layers,
  Lock,
  Package,
  Play,
  Search,
  ShieldCheck,
  Store,
  Trash2,
  Upload,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import { InlineAgentDrawer } from "../components/config/InlineAgentDrawer";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import { WorkflowPreviewCanvas } from "../components/studio/WorkflowPreviewCanvas";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  inferNodeKind,
  isValidSlug,
  normalizeAgentId,
  resolveAgentProfile,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Field,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  Textarea,
  toast,
} from "../components/ui";
import type {
  AgentProfile,
  AssetAgent,
  AssetMarketCatalog,
  AssetPluginSummary,
  AssetWorkflow,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../types";

interface Props {
  catalog: AssetMarketCatalog;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  hasWorkspace: boolean;
  isRemote?: boolean;
  remoteLabel?: string | null;
  onRefreshAssets: () => Promise<void>;
  onInstantiate: (marketId: string, version: string) => Promise<void>;
  onOpenInStudio?: (entryKey: string) => void;
  onAgentsUpdated?: (next: AgentProfile[]) => void;
}

type AssetTypeTab = "workflows" | "agents";
type WorkflowPreviewTab = "graph" | "detail" | "yaml";
type AgentPreviewTab = "detail" | "prompt";
type ExportModeTab = "plugin" | "custom";

interface WorkflowSummaryStats {
  taskCount: number;
  subflowCount: number;
  reviewGateCount: number;
  inputCount: number;
}

function collectWorkflowStats(doc: StudioWorkflowDoc | null): WorkflowSummaryStats {
  const stats: WorkflowSummaryStats = {
    taskCount: 0,
    subflowCount: 0,
    reviewGateCount: 0,
    inputCount: doc?.inputs ? Object.keys(doc.inputs).length : 0,
  };
  if (!doc) return stats;

  const walk = (nodes: StudioNodeData[]) => {
    for (const n of nodes) {
      const kind = inferNodeKind(n);
      if (kind === "task") stats.taskCount += 1;
      else if (kind === "workflow") stats.subflowCount += 1;
      if (n.review_gate) stats.reviewGateCount += 1;
      if (n.workflow?.nodes) walk(n.workflow.nodes);
    }
  };
  walk(doc.nodes ?? []);
  return stats;
}

function NodeDetailList({
  nodes,
  agents,
  depth = 0,
}: {
  nodes: StudioNodeData[];
  agents: AgentProfile[];
  depth?: number;
}) {
  const workNodes = nodes.filter((n) => {
    const k = inferNodeKind(n);
    return k !== "start" && k !== "end";
  });
  if (workNodes.length === 0) {
    return (
      <div className="zf-studio-empty-hint">
        {depth === 0 ? "暂无任务节点" : "子工作流暂无内部任务节点"}
      </div>
    );
  }
  return (
    <div className={`zf-market-node-list ${depth > 0 ? "is-nested" : ""}`.trim()}>
      {workNodes.map((n, idx) => {
        const kind = inferNodeKind(n);
        const isWf = kind === "workflow";
        const agentRef = isWf
          ? n.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
          : n.agent;
        const resolvedAgent = resolveAgentProfile(agents, agentRef);
        const agentNorm = normalizeAgentId(agentRef);
        const agentLabel = resolvedAgent
          ? `${resolvedAgent.name} (${resolvedAgent.id})`
          : agentNorm || "未指定";
        return (
          <div key={`${depth}-${n.id}`} className="zf-market-node-item">
            <div className="zf-market-node-item-head">
              <div className="zf-market-node-item-title">
                <span className="zf-flow-node-order">
                  #{String(n.order ?? idx + 1).padStart(2, "0")}
                </span>
                <strong>{n.name}</strong>
                <code className="zf-mono zf-studio-id-chip">{n.id}</code>
                {isWf && (
                  <Badge variant="info">
                    <FolderTree size={10} /> 子工作流
                  </Badge>
                )}
                {n.dynamic && (
                  <Badge variant="dynamic">
                    <Layers size={10} /> 动态
                  </Badge>
                )}
                {n.review_gate && (
                  <Badge variant={n.review_gate.required ? "warn" : "info"}>
                    <ShieldCheck size={10} />
                    {n.review_gate.required ? "必审门禁" : "可选评审"}
                  </Badge>
                )}
              </div>
              <span className="zf-market-node-item-agent">
                <Bot size={11} /> {agentLabel}
              </span>
            </div>
            {n.when?.trim() && (
              <div className="zf-market-node-item-line">
                <GitBranch size={11} />
                <span>条件：</span>
                <code className="zf-inline-code">{n.when}</code>
              </div>
            )}
            {n.artifacts && n.artifacts.length > 0 && (
              <div className="zf-market-node-item-chips">
                <span className="zf-market-node-item-sublabel">
                  <FileText size={11} /> 产物
                </span>
                {n.artifacts.map((art) => (
                  <Badge key={art.name} variant="neutral" mono>
                    {art.name}: {art.path}
                  </Badge>
                ))}
              </div>
            )}
            {isWf && n.workflow?.nodes && (
              <NodeDetailList nodes={n.workflow.nodes} agents={agents} depth={depth + 1} />
            )}
          </div>
        );
      })}
    </div>
  );
}

function sourceBadgeLabel(sourceKind: string, pluginId: string | null): string {
  switch (sourceKind) {
    case "official_plugin":
      return `官方插件 · ${pluginId ?? ""}`;
    case "imported_plugin":
      return `导入插件 · ${pluginId ?? ""}`;
    case "builtin":
      return "核心内置";
    default:
      return "自定义";
  }
}

export function MarketView({
  catalog,
  agents,
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  hasWorkspace,
  isRemote = false,
  remoteLabel,
  onRefreshAssets,
  onInstantiate,
  onOpenInStudio,
  onAgentsUpdated,
}: Props) {
  const [assetTab, setAssetTab] = useState<AssetTypeTab>("workflows");
  const [query, setQuery] = useState("");
  const [pluginFilter, setPluginFilter] = useState<string>("all");

  // Workflow preview state
  const [previewWfKey, setPreviewWfKey] = useState("");
  const [previewYaml, setPreviewYaml] = useState<string | null>(null);
  const [previewLayout, setPreviewLayout] = useState<
    Record<string, { x: number; y: number }> | undefined
  >(undefined);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [wfPreviewTab, setWfPreviewTab] = useState<WorkflowPreviewTab>("graph");
  const [deleteTarget, setDeleteTarget] = useState<AssetWorkflow | null>(null);
  const previewReqIdRef = useRef(0);

  // Agent preview state
  const [previewAgentId, setPreviewAgentId] = useState("");
  const [agentPreviewTab, setAgentPreviewTab] = useState<AgentPreviewTab>("detail");
  const [cloneDrawerAgent, setCloneDrawerAgent] = useState<AgentProfile | null>(null);

  // Import / Export modals
  const [importModalOpen, setImportModalOpen] = useState(false);
  const [remotePickerMode, setRemotePickerMode] = useState<"file" | "directory" | null>(null);
  const [overwriteConfirm, setOverwriteConfirm] = useState<{
    sourcePath: string;
    message: string;
  } | null>(null);
  const [exportModalOpen, setExportModalOpen] = useState(false);
  const [exportMode, setExportMode] = useState<ExportModeTab>("plugin");
  const [exportPluginId, setExportPluginId] = useState("");
  const [exportBusy, setExportBusy] = useState(false);

  // Custom export form state
  const [expId, setExpId] = useState("my-asset-pack");
  const [expName, setExpName] = useState("我的自包含资产插件");
  const [expVersion, setExpVersion] = useState("1.0.0");
  const [expDesc, setExpDesc] = useState("");
  const [expWfIds, setExpWfIds] = useState<string[]>([]);
  const [expAgentIds, setExpAgentIds] = useState<string[]>([]);
  const [expSkillIds, setExpSkillIds] = useState<string[]>([]);
  const [expMcpIds, setExpMcpIds] = useState<string[]>([]);

  const pluginMap = useMemo(() => {
    const map = new Map<string, AssetPluginSummary>();
    for (const p of catalog.plugins) map.set(p.plugin_id, p);
    return map;
  }, [catalog.plugins]);

  const needle = query.trim().toLowerCase();

  const visibleWorkflows = useMemo(() => {
    return catalog.workflows.filter((w) => {
      if (pluginFilter === "custom" && w.plugin_id !== null) return false;
      if (pluginFilter !== "all" && pluginFilter !== "custom" && w.plugin_id !== pluginFilter) {
        return false;
      }
      if (!needle) return true;
      return (
        w.id.toLowerCase().includes(needle) ||
        w.name.toLowerCase().includes(needle) ||
        w.description.toLowerCase().includes(needle) ||
        (w.plugin_id ?? "").toLowerCase().includes(needle) ||
        w.tags.some((t) => t.toLowerCase().includes(needle))
      );
    });
  }, [catalog.workflows, pluginFilter, needle]);

  const visibleAgents = useMemo(() => {
    return catalog.agents.filter((a) => {
      if (pluginFilter === "custom" && a.plugin_id !== null) return false;
      if (pluginFilter !== "all" && pluginFilter !== "custom" && a.plugin_id !== pluginFilter) {
        return false;
      }
      if (!needle) return true;
      return (
        a.id.toLowerCase().includes(needle) ||
        a.name.toLowerCase().includes(needle) ||
        a.description.toLowerCase().includes(needle) ||
        (a.plugin_id ?? "").toLowerCase().includes(needle)
      );
    });
  }, [catalog.agents, pluginFilter, needle]);

  const previewWf = useMemo(
    () => visibleWorkflows.find((w) => w.entry_key === previewWfKey) ?? null,
    [visibleWorkflows, previewWfKey]
  );

  const previewAgent = useMemo<AssetAgent | null>(
    () => visibleAgents.find((a) => a.id === previewAgentId) ?? visibleAgents[0] ?? null,
    [visibleAgents, previewAgentId]
  );

  const loadWorkflowPreview = useCallback(async (wf: AssetWorkflow) => {
    const reqId = ++previewReqIdRef.current;
    setPreviewWfKey(wf.entry_key);
    setPreviewLoading(true);
    try {
      const [raw, layoutJson] = await Promise.all([
        api.marketGetYaml(wf.id, wf.version),
        api.marketGetLayout(wf.id, wf.version).catch(() => null),
      ]);
      if (previewReqIdRef.current !== reqId) return;
      let parsedLayout: Record<string, { x: number; y: number }> | undefined;
      if (layoutJson) {
        try {
          const parsed = JSON.parse(layoutJson) as {
            nodes?: Record<string, { x: number; y: number }>;
          };
          if (parsed.nodes && Object.keys(parsed.nodes).length > 0) {
            parsedLayout = parsed.nodes;
          }
        } catch {
          // 忽略异常布局 JSON
        }
      }
      setPreviewYaml(raw);
      setPreviewLayout(parsedLayout);
    } catch (e) {
      if (previewReqIdRef.current !== reqId) return;
      setPreviewYaml(null);
      setPreviewLayout(undefined);
      toast.err(`预览加载失败：${String(e)}`);
    } finally {
      if (previewReqIdRef.current === reqId) setPreviewLoading(false);
    }
  }, []);

  useEffect(() => {
    if (visibleWorkflows.length === 0) {
      if (previewWfKey) {
        setPreviewWfKey("");
        setPreviewYaml(null);
        setPreviewLayout(undefined);
      }
      return;
    }
    if (!visibleWorkflows.some((w) => w.entry_key === previewWfKey)) {
      void loadWorkflowPreview(visibleWorkflows[0]);
    }
  }, [visibleWorkflows, previewWfKey, loadWorkflowPreview]);

  useEffect(() => {
    if (visibleAgents.length > 0 && !visibleAgents.some((a) => a.id === previewAgentId)) {
      setPreviewAgentId(visibleAgents[0].id);
    }
  }, [visibleAgents, previewAgentId]);

  const previewDoc = useMemo<StudioWorkflowDoc | null>(() => {
    if (!previewYaml) return null;
    try {
      const parsed = yaml.load(previewYaml) as StudioWorkflowDoc | null;
      if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) return null;
      return parsed;
    } catch {
      return null;
    }
  }, [previewYaml]);

  const previewStats = useMemo(() => collectWorkflowStats(previewDoc), [previewDoc]);
  const orchAgentRef = previewDoc?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT;
  const resolvedOrchAgent = resolveAgentProfile(agents, orchAgentRef);
  const orchAgentNorm = normalizeAgentId(orchAgentRef);

  const customWorkflowsForExport = useMemo(
    () => catalog.workflows.filter((w) => !w.readonly && !w.plugin_id),
    [catalog.workflows]
  );
  const customAgentsForExport = useMemo(
    () => catalog.agents.filter((a) => a.source_kind === "custom"),
    [catalog.agents]
  );
  const customSkillsForExport = useMemo(
    () => sharedSkills.filter((s) => s.source !== "builtin" && s.source !== "plugin"),
    [sharedSkills]
  );
  const customMcpsForExport = useMemo(
    () => sharedMcps.filter((m) => m.id !== "zeroflow-core" && m.source !== "plugin"),
    [sharedMcps]
  );

  const doImport = async (sourcePath: string, overwrite = false) => {
    setExportBusy(true);
    try {
      const res = await api.importAssetPlugin(sourcePath, overwrite);
      await onRefreshAssets();
      setImportModalOpen(false);
      setOverwriteConfirm(null);
      toast.ok(
        `已导入资产插件「${res.name}」(${res.plugin_id}@${res.version})：${res.workflow_count} 工作流 / ${res.agent_count} 智能体 / ${res.skill_count} Skill / ${res.mcp_count} MCP`
      );
    } catch (e) {
      const msg = String(e);
      if (msg.includes("PLUGIN_EXISTS:")) {
        setOverwriteConfirm({
          sourcePath,
          message: msg.replace(/^.*PLUGIN_EXISTS:/, "").trim(),
        });
      } else {
        toast.err(msg);
      }
    } finally {
      setExportBusy(false);
    }
  };

  const handlePickImport = async (mode: "file" | "directory") => {
    if (isRemote) {
      setRemotePickerMode(mode);
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中选择本地资产插件包或目录");
      return;
    }
    const picked = await open(
      mode === "directory"
        ? { directory: true, multiple: false, title: "选择包含 zfw.toml 的资产插件目录" }
        : {
            directory: false,
            multiple: false,
            title: "选择资产插件包 (.zfw)",
            filters: [{ name: "ZeroFlow 资产插件", extensions: ["zfw", "zfa"] }],
          }
    );
    if (typeof picked === "string" && picked.trim()) {
      await doImport(picked);
    }
  };

  const openExportModalForPlugin = (pluginId?: string) => {
    const fallbackId = pluginId || catalog.plugins[0]?.plugin_id || "";
    setExportPluginId(fallbackId);
    setExportMode(fallbackId ? "plugin" : "custom");
    setExportModalOpen(true);
  };

  const handleExecuteExportPlugin = async () => {
    const target = pluginMap.get(exportPluginId);
    if (!target) {
      toast.err("请选择要导出的资产插件");
      return;
    }
    let outPath: string | null = null;
    if (isRemote) {
      outPath =
        window.prompt(
          "请输入远端导出路径（.zfw）：",
          `~/${target.plugin_id}-${target.version}.zfw`
        ) ?? null;
    } else if (isTauriEnv()) {
      outPath = await save({
        title: `导出资产插件 ${target.name}`,
        defaultPath: `${target.plugin_id}-${target.version}.zfw`,
        filters: [{ name: "ZeroFlow 资产插件", extensions: ["zfw"] }],
      });
    } else {
      toast.warn("请在桌面端中执行导出");
      return;
    }
    if (!outPath?.trim()) return;
    setExportBusy(true);
    try {
      const res = await api.exportAssetPlugin(target.plugin_id, outPath.trim());
      setExportModalOpen(false);
      toast.ok(
        `已导出 ${res.plugin_id}@${res.version} -> ${res.output_path}（${res.workflow_count} 工作流 / ${res.agent_count} 智能体 / ${res.skill_count} Skill / ${res.mcp_count} MCP）`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setExportBusy(false);
    }
  };

  const handleExecuteExportCustom = async () => {
    const cleanId = expId.trim();
    if (!isValidSlug(cleanId)) {
      toast.err("插件 ID 需以小写字母开头，仅含小写字母、数字、- 或 _");
      return;
    }
    if (expWfIds.length === 0 && expAgentIds.length === 0) {
      toast.err("请至少勾选 1 个工作流或 1 个智能体");
      return;
    }
    let outPath: string | null = null;
    if (isRemote) {
      outPath =
        window.prompt(
          "请输入远端导出路径（.zfw）：",
          `~/${cleanId}-${expVersion.trim() || "1.0.0"}.zfw`
        ) ?? null;
    } else if (isTauriEnv()) {
      outPath = await save({
        title: `导出自定义资产插件 ${cleanId}`,
        defaultPath: `${cleanId}-${expVersion.trim() || "1.0.0"}.zfw`,
        filters: [{ name: "ZeroFlow 资产插件", extensions: ["zfw"] }],
      });
    } else {
      toast.warn("请在桌面端中执行导出");
      return;
    }
    if (!outPath?.trim()) return;
    setExportBusy(true);
    try {
      const res = await api.exportCustomAssetPlugin({
        plugin_id: cleanId,
        name: expName.trim() || cleanId,
        version: expVersion.trim() || "1.0.0",
        description: expDesc.trim(),
        tags: ["custom"],
        workflow_ids: expWfIds,
        agent_ids: expAgentIds,
        extra_skill_ids: expSkillIds,
        extra_mcp_ids: expMcpIds,
        output_path: outPath.trim(),
      });
      setExportModalOpen(false);
      toast.ok(
        `已打包导出自包含资产插件 ${res.plugin_id}@${res.version} -> ${res.output_path}（${res.workflow_count} 工作流 / ${res.agent_count} 智能体 / ${res.skill_count} Skill / ${res.mcp_count} MCP / ${res.hook_count} Hook）`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setExportBusy(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    try {
      await api.marketDeleteWorkflow(deleteTarget.id, deleteTarget.version);
      if (previewWfKey === deleteTarget.entry_key) {
        setPreviewWfKey("");
        setPreviewYaml(null);
        setPreviewLayout(undefined);
      }
      setDeleteTarget(null);
      await onRefreshAssets();
      toast.ok(`已删除自定义工作流 ${deleteTarget.id}@${deleteTarget.version}`);
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
      setDeleteTarget(null);
    }
  };

  const toggleId = (setter: React.Dispatch<React.SetStateAction<string[]>>, id: string) => {
    setter((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  return (
    <div className="zf-market-layout">
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Store size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">资产集市</h2>
          <SegmentedControl<AssetTypeTab>
            value={assetTab}
            onChange={setAssetTab}
            options={[
              {
                value: "workflows",
                label: "工作流",
                icon: <Workflow size={13} />,
                count: visibleWorkflows.length,
              },
              {
                value: "agents",
                label: "智能体",
                icon: <Bot size={13} />,
                count: visibleAgents.length,
              },
            ]}
          />
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 170 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索名称、命名空间..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <div style={{ width: 150 }}>
            <Select value={pluginFilter} onChange={(e) => setPluginFilter(e.target.value)}>
              <option value="all">全部来源</option>
              <option value="custom">本地自定义</option>
              {catalog.plugins.map((p) => (
                <option key={p.plugin_id} value={p.plugin_id}>
                  插件：{p.plugin_id}
                </option>
              ))}
            </Select>
          </div>
          <Button
            variant="secondary"
            size="sm"
            disabled={exportBusy}
            onClick={() => openExportModalForPlugin()}
          >
            <Upload size={13} /> 导出插件
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={exportBusy}
            onClick={() => setImportModalOpen(true)}
          >
            <Download size={13} /> 导入插件
          </Button>
        </div>
      </div>

      {assetTab === "workflows" ? (
        <div className="zf-market-grid">
          <Panel>
            <PanelHeader
              title="工作流资产"
              icon={<Workflow size={14} />}
              actions={
                <Badge variant="neutral" className="zf-tabular">
                  {visibleWorkflows.length}
                </Badge>
              }
            />
            <PanelBody>
              {visibleWorkflows.length === 0 ? (
                <EmptyState icon={<Workflow size={18} />} title="无匹配工作流资产" />
              ) : (
                visibleWorkflows.map((w) => {
                  const isSelected = previewWfKey === w.entry_key;
                  return (
                    <Card
                      key={w.entry_key}
                      variant="interactive"
                      padding="md"
                      selected={isSelected}
                      role="button"
                      tabIndex={0}
                      className="zf-market-card"
                      onClick={() => void loadWorkflowPreview(w)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          void loadWorkflowPreview(w);
                        }
                      }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 10, flexWrap: "wrap" }}>
                        <div style={{ display: "flex", flexDirection: "column", gap: 4, minWidth: 0, flex: "1 1 200px" }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <strong style={{ fontSize: "var(--zf-text-md)" }}>{w.name}</strong>
                            <span className="zf-ns-chip zf-mono">
                              {w.namespace ? (
                                <>
                                  <span className="zf-ns-prefix">{w.namespace}:</span>
                                  <span>{w.local_id}</span>
                                </>
                              ) : (
                                w.id
                              )}
                            </span>
                            <Badge variant="neutral" mono>
                              v{w.version}
                            </Badge>
                            {w.readonly ? (
                              <Badge variant="info">
                                <Lock size={9} /> {sourceBadgeLabel(w.source_kind, w.plugin_id)}
                              </Badge>
                            ) : (
                              <Badge variant="ok">自定义</Badge>
                            )}
                          </div>
                          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)", lineHeight: 1.45 }}>
                            {w.description || "无描述"}
                          </div>
                        </div>

                        <div style={{ display: "flex", gap: 6, flexShrink: 0 }} onClick={(e) => e.stopPropagation()}>
                          <Button
                            variant="primary"
                            size="sm"
                            disabled={!hasWorkspace}
                            title={hasWorkspace ? "在当前项目中启动此工作流" : "请先在左侧添加并选择项目"}
                            onClick={() => void onInstantiate(w.id, w.version)}
                          >
                            <Play size={13} /> 启动
                          </Button>
                          {!w.readonly && (
                            <Button
                              variant="danger"
                              size="sm"
                              title="删除自定义工作流"
                              onClick={() => setDeleteTarget(w)}
                            >
                              <Trash2 size={13} />
                            </Button>
                          )}
                        </div>
                      </div>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                          {w.tags.map((t) => (
                            <Badge key={t} variant="accent">
                              #{t}
                            </Badge>
                          ))}
                        </div>
                        <span className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-faint)" }}>
                          {w.blake3.slice(0, 12)}
                        </span>
                      </div>
                    </Card>
                  );
                })
              )}
            </PanelBody>
          </Panel>

          <Panel>
            <PanelHeader
              title={previewWf ? previewWf.name : "工作流预览"}
              icon={<Workflow size={14} />}
              actions={
                previewWf ? (
                  <SegmentedControl<WorkflowPreviewTab>
                    value={wfPreviewTab}
                    onChange={setWfPreviewTab}
                    options={[
                      { value: "graph", label: "流程图", icon: <Workflow size={12} /> },
                      { value: "detail", label: "详情", icon: <Layers size={12} /> },
                      { value: "yaml", label: "YAML", icon: <FileCode2 size={12} /> },
                    ]}
                  />
                ) : undefined
              }
            />

            {previewWf ? (
              <>
                <div className="zf-market-preview-meta">
                  <div className="zf-market-preview-meta-main">
                    <div className="zf-market-preview-meta-badges">
                      <span className="zf-ns-chip zf-mono">
                        {previewWf.namespace ? (
                          <>
                            <span className="zf-ns-prefix">{previewWf.namespace}:</span>
                            <span>{previewWf.local_id}</span>
                          </>
                        ) : (
                          previewWf.id
                        )}
                      </span>
                      {previewWf.readonly ? (
                        <Badge variant="info">
                          <Lock size={10} /> 只读（不可直接编辑）
                        </Badge>
                      ) : (
                        <Badge variant="ok">自定义（可编辑）</Badge>
                      )}
                      {previewDoc && (
                        <>
                          <Badge variant="neutral" className="zf-tabular">
                            {previewStats.taskCount} 任务
                          </Badge>
                          {previewStats.subflowCount > 0 && (
                            <Badge variant="info" className="zf-tabular">
                              {previewStats.subflowCount} 子工作流
                            </Badge>
                          )}
                        </>
                      )}
                    </div>
                    {previewWf.description && (
                      <div className="zf-market-preview-meta-desc">{previewWf.description}</div>
                    )}
                  </div>
                  <div style={{ display: "flex", gap: 6, flexShrink: 0, flexWrap: "wrap" }}>
                    {previewWf.plugin_id && (
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => openExportModalForPlugin(previewWf.plugin_id!)}
                      >
                        <Upload size={13} /> 导出所属插件
                      </Button>
                    )}
                    {onOpenInStudio && (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => onOpenInStudio(previewWf.entry_key)}
                      >
                        <Workflow size={13} />
                        {previewWf.readonly ? "在编排器只读查看" : "在编排器编辑"}
                      </Button>
                    )}
                  </div>
                </div>

                <div className="zf-market-preview-body">
                  {previewLoading && !previewYaml ? (
                    <EmptyState icon={<Workflow size={18} />} title="正在加载工作流预览..." />
                  ) : wfPreviewTab === "graph" ? (
                    previewDoc ? (
                      <WorkflowPreviewCanvas
                        doc={previewDoc}
                        layoutPositions={previewLayout}
                        agents={agents}
                        entryKey={previewWf.entry_key}
                      />
                    ) : (
                      <EmptyState icon={<Workflow size={18} />} title="无法解析流程图结构" />
                    )
                  ) : wfPreviewTab === "detail" ? (
                    <div className="zf-market-preview-detail">
                      <div className="zf-market-detail-section">
                        <div className="zf-market-detail-section-title">
                          <Layers size={12} /> 基本信息
                        </div>
                        <div className="zf-market-detail-kv-grid">
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">命名空间 ID</span>
                            <code className="zf-mono zf-market-detail-v">{previewWf.id}</code>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">版本</span>
                            <code className="zf-mono zf-market-detail-v">{previewWf.version}</code>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">总编排 Agent</span>
                            <span className="zf-market-detail-v">
                              {resolvedOrchAgent
                                ? `${resolvedOrchAgent.name} (${resolvedOrchAgent.id})`
                                : orchAgentNorm}
                            </span>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">来源类型</span>
                            <span className="zf-market-detail-v">
                              {sourceBadgeLabel(previewWf.source_kind, previewWf.plugin_id)}
                            </span>
                          </div>
                        </div>
                      </div>

                      {previewWf.plugin_id && pluginMap.get(previewWf.plugin_id) && (() => {
                        const p = pluginMap.get(previewWf.plugin_id)!;
                        return (
                          <div className="zf-market-detail-section">
                            <div className="zf-market-detail-section-title">
                              <Package size={12} /> 所属资产插件自包含清单
                            </div>
                            <div className="zf-asset-counts-row">
                              <Badge variant="neutral">工作流 {p.workflow_count}</Badge>
                              <Badge variant="neutral">智能体 {p.agent_count}</Badge>
                              <Badge variant="neutral">Skill {p.skill_count}</Badge>
                              <Badge variant="neutral">MCP {p.mcp_count}</Badge>
                              <Badge variant="neutral">Hook {p.hook_count}</Badge>
                              <Badge variant="neutral">模板 {p.template_count}</Badge>
                            </div>
                          </div>
                        );
                      })()}

                      {previewDoc && previewDoc.inputs && Object.keys(previewDoc.inputs).length > 0 && (
                        <div className="zf-market-detail-section">
                          <div className="zf-market-detail-section-title">
                            <FileInput size={12} /> 输入参数 ({Object.keys(previewDoc.inputs).length})
                          </div>
                          <div className="zf-market-inputs-list">
                            {Object.entries(previewDoc.inputs).map(([k, spec]) => (
                              <div key={k} className="zf-market-input-row">
                                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                  <code className="zf-mono" style={{ fontWeight: 600 }}>{k}</code>
                                  <Badge variant="neutral" mono>{spec.type || "string"}</Badge>
                                  {spec.required && <Badge variant="warn">必填</Badge>}
                                </div>
                                {spec.label && <div className="zf-market-input-sub">{spec.label}</div>}
                              </div>
                            ))}
                          </div>
                        </div>
                      )}

                      {previewDoc && (
                        <div className="zf-market-detail-section">
                          <div className="zf-market-detail-section-title">
                            <Workflow size={12} /> 阶段与节点结构
                          </div>
                          <NodeDetailList nodes={previewDoc.nodes ?? []} agents={agents} />
                        </div>
                      )}
                    </div>
                  ) : previewYaml ? (
                    <div className="zf-market-preview-yaml">
                      <CodeBlock fill title={`${previewWf.id}@${previewWf.version}.zf.yaml`} language="yaml" code={previewYaml} />
                    </div>
                  ) : (
                    <EmptyState icon={<FileCode2 size={18} />} title="暂无 YAML 内容" />
                  )}
                </div>
              </>
            ) : (
              <PanelBody>
                <EmptyState icon={<Workflow size={18} />} title="点击左侧工作流卡片即可预览" />
              </PanelBody>
            )}
          </Panel>
        </div>
      ) : (
        <div className="zf-market-grid">
          <Panel>
            <PanelHeader
              title="智能体资产"
              icon={<Bot size={14} />}
              actions={
                <Badge variant="neutral" className="zf-tabular">
                  {visibleAgents.length}
                </Badge>
              }
            />
            <PanelBody>
              {visibleAgents.length === 0 ? (
                <EmptyState icon={<Bot size={18} />} title="无匹配智能体资产" />
              ) : (
                visibleAgents.map((a) => {
                  const isSelected = previewAgent?.id === a.id;
                  return (
                    <Card
                      key={a.id}
                      variant="interactive"
                      padding="md"
                      selected={isSelected}
                      role="button"
                      tabIndex={0}
                      className="zf-market-card"
                      onClick={() => setPreviewAgentId(a.id)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          setPreviewAgentId(a.id);
                        }
                      }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 8, flexWrap: "wrap" }}>
                        <div style={{ display: "flex", flexDirection: "column", gap: 4, minWidth: 0, flex: "1 1 200px" }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                            <strong style={{ fontSize: "var(--zf-text-md)" }}>{a.name}</strong>
                            <span className="zf-ns-chip zf-mono">
                              {a.namespace ? (
                                <>
                                  <span className="zf-ns-prefix">{a.namespace}:</span>
                                  <span>{a.local_id}</span>
                                </>
                              ) : (
                                a.id
                              )}
                            </span>
                            <Badge variant={a.role_kind === "orchestrator" ? "accent" : "neutral"}>
                              {a.role_kind === "orchestrator" ? "编排" : "执行"}
                            </Badge>
                            {a.readonly ? (
                              <Badge variant="info">
                                <Lock size={9} /> {sourceBadgeLabel(a.source_kind, a.plugin_id)}
                              </Badge>
                            ) : a.source_kind === "builtin" ? (
                              <Badge variant="ok">核心内置</Badge>
                            ) : (
                              <Badge variant="warn">自定义</Badge>
                            )}
                          </div>
                          <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)", lineHeight: 1.45 }}>
                            {a.description || "无描述"}
                          </div>
                        </div>
                      </div>
                      <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                        <Badge variant="neutral">Skills {a.skills.length}</Badge>
                        <Badge variant="neutral">MCP {a.mcps.length}</Badge>
                        <Badge variant="neutral">Hooks {a.hooks_count}</Badge>
                      </div>
                    </Card>
                  );
                })
              )}
            </PanelBody>
          </Panel>

          <Panel>
            <PanelHeader
              title={previewAgent ? previewAgent.name : "智能体预览"}
              icon={<Bot size={14} />}
              actions={
                previewAgent ? (
                  <SegmentedControl<AgentPreviewTab>
                    value={agentPreviewTab}
                    onChange={setAgentPreviewTab}
                    options={[
                      { value: "detail", label: "详情", icon: <Layers size={12} /> },
                      { value: "prompt", label: "System Prompt", icon: <FileCode2 size={12} /> },
                    ]}
                  />
                ) : undefined
              }
            />
            {previewAgent ? (
              <>
                <div className="zf-market-preview-meta">
                  <div className="zf-market-preview-meta-main">
                    <div className="zf-market-preview-meta-badges">
                      <span className="zf-ns-chip zf-mono">
                        {previewAgent.namespace ? (
                          <>
                            <span className="zf-ns-prefix">{previewAgent.namespace}:</span>
                            <span>{previewAgent.local_id}</span>
                          </>
                        ) : (
                          previewAgent.id
                        )}
                      </span>
                      {previewAgent.readonly && (
                        <Badge variant="info">
                          <Lock size={10} /> 只读（不可直接编辑）
                        </Badge>
                      )}
                    </div>
                    {previewAgent.description && (
                      <div className="zf-market-preview-meta-desc">{previewAgent.description}</div>
                    )}
                  </div>
                  <div style={{ display: "flex", gap: 6, flexShrink: 0, flexWrap: "wrap" }}>
                    {previewAgent.plugin_id && (
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => openExportModalForPlugin(previewAgent.plugin_id!)}
                      >
                        <Upload size={13} /> 导出所属插件
                      </Button>
                    )}
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() => setCloneDrawerAgent(previewAgent.profile)}
                    >
                      <Copy size={13} /> 派生为自定义智能体
                    </Button>
                  </div>
                </div>

                <div className="zf-market-preview-body">
                  {agentPreviewTab === "detail" ? (
                    <div className="zf-market-preview-detail">
                      <div className="zf-market-detail-section">
                        <div className="zf-market-detail-section-title">
                          <Bot size={12} /> 身份与执行配置
                        </div>
                        <div className="zf-market-detail-kv-grid">
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">命名空间 ID</span>
                            <code className="zf-mono zf-market-detail-v">{previewAgent.id}</code>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">职责角色</span>
                            <span className="zf-market-detail-v">
                              {previewAgent.role_kind === "orchestrator" ? "编排者" : "执行者"}
                            </span>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">默认 Runtime</span>
                            <code className="zf-mono zf-market-detail-v">
                              {previewAgent.runtime_id || "跟随项目/全局默认"}
                            </code>
                          </div>
                          <div className="zf-market-detail-kv">
                            <span className="zf-market-detail-k">默认模型</span>
                            <code className="zf-mono zf-market-detail-v">
                              {previewAgent.model_id || "跟随 Runtime 默认"}
                            </code>
                          </div>
                        </div>
                      </div>

                      <div className="zf-market-detail-section">
                        <div className="zf-market-detail-section-title">
                          <ShieldCheck size={12} /> 工具权限与能力挂载
                        </div>
                        <div className="zf-asset-counts-row">
                          <Badge variant={previewAgent.profile.tools_policy.allow_shell ? "ok" : "warn"}>
                            Shell: {previewAgent.profile.tools_policy.allow_shell ? "允许" : "禁止"}
                          </Badge>
                          <Badge variant={previewAgent.profile.tools_policy.allow_file_write ? "ok" : "warn"}>
                            写文件: {previewAgent.profile.tools_policy.allow_file_write ? "允许" : "禁止"}
                          </Badge>
                        </div>
                        {previewAgent.skills.length > 0 && (
                          <div className="zf-market-node-item-chips">
                            <span className="zf-market-node-item-sublabel">Skills</span>
                            {previewAgent.skills.map((s) => (
                              <Badge key={s} variant="neutral" mono>{s}</Badge>
                            ))}
                          </div>
                        )}
                        {previewAgent.mcps.length > 0 && (
                          <div className="zf-market-node-item-chips">
                            <span className="zf-market-node-item-sublabel">MCP</span>
                            {previewAgent.mcps.map((m) => (
                              <Badge key={m} variant="neutral" mono>{m}</Badge>
                            ))}
                          </div>
                        )}
                        {previewAgent.profile.hooks.length > 0 && (
                          <div className="zf-market-node-item-chips">
                            <span className="zf-market-node-item-sublabel">Hooks</span>
                            {previewAgent.profile.hooks.map((h) => (
                              <Badge key={`${h.event}:${h.id}`} variant="info" mono>
                                {h.event}:{h.id}
                              </Badge>
                            ))}
                          </div>
                        )}
                      </div>
                    </div>
                  ) : (
                    <div className="zf-market-preview-detail">
                      <div className="zf-doc-surface" style={{ padding: 14 }}>
                        <MarkdownContent content={previewAgent.profile.system_prompt || "(空)"} variant="document" />
                      </div>
                    </div>
                  )}
                </div>
              </>
            ) : (
              <PanelBody>
                <EmptyState icon={<Bot size={18} />} title="点击左侧智能体卡片即可预览" />
              </PanelBody>
            )}
          </Panel>
        </div>
      )}

      {/* 删除自定义工作流确认 */}
      <Modal
        open={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        title="删除自定义工作流"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>取消</Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>删除</Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定从资产集市删除自定义工作流{" "}
          <strong className="zf-mono">{deleteTarget?.id}@{deleteTarget?.version}</strong>？
        </div>
      </Modal>

      {/* 导入资产插件 */}
      <Modal
        open={importModalOpen}
        onClose={() => setImportModalOpen(false)}
        title="导入资产插件"
        subtitle="支持自包含 .zfw 插件包或含 zfw.toml 的插件目录；插件内工作流与智能体将按插件名自动建立命名空间隔离且保持只读"
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <Button variant="primary" disabled={exportBusy} onClick={() => void handlePickImport("file")}>
            <Download size={14} /> 导入 .zfw 资产插件包文件
          </Button>
          <Button variant="secondary" disabled={exportBusy} onClick={() => void handlePickImport("directory")}>
            <FolderInput size={14} /> 导入未打包资产插件目录
          </Button>
        </div>
      </Modal>

      <Modal
        open={overwriteConfirm !== null}
        onClose={() => setOverwriteConfirm(null)}
        title="确认覆盖已安装插件"
        footer={
          <>
            <Button variant="ghost" onClick={() => setOverwriteConfirm(null)}>取消</Button>
            <Button
              variant="primary"
              disabled={exportBusy}
              onClick={() => overwriteConfirm && void doImport(overwriteConfirm.sourcePath, true)}
            >
              覆盖升级
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          {overwriteConfirm?.message}
        </div>
      </Modal>

      {/* 导出资产插件 Modal */}
      <Modal
        open={exportModalOpen}
        onClose={() => !exportBusy && setExportModalOpen(false)}
        title="导出自包含资产插件 (.zfw)"
        subtitle="导出的 .zfw 包完整自包含 workflow / agent / skill / mcp / hook / template，可在任意 ZeroFlow 实例离线导入运行"
        size="md"
        footer={
          <>
            <Button variant="ghost" disabled={exportBusy} onClick={() => setExportModalOpen(false)}>取消</Button>
            <Button
              variant="primary"
              disabled={exportBusy || (exportMode === "plugin" ? !exportPluginId : expWfIds.length + expAgentIds.length === 0)}
              onClick={() =>
                void (exportMode === "plugin" ? handleExecuteExportPlugin() : handleExecuteExportCustom())
              }
            >
              <Upload size={13} /> {exportBusy ? "导出中..." : "选择保存路径并导出"}
            </Button>
          </>
        }
      >
        <SegmentedControl<ExportModeTab>
          fullWidth
          value={exportMode}
          onChange={setExportMode}
          options={[
            { value: "plugin", label: "导出已安装插件", icon: <Package size={12} /> },
            { value: "custom", label: "自定义资产打包导出", icon: <Layers size={12} /> },
          ]}
        />

        {exportMode === "plugin" ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 10, marginTop: 8 }}>
            <Field label="选择资产插件">
              <Select value={exportPluginId} onChange={(e) => setExportPluginId(e.target.value)}>
                {catalog.plugins.map((p) => (
                  <option key={p.plugin_id} value={p.plugin_id}>
                    {p.name} ({p.plugin_id}@{p.version}) · {p.origin === "official" ? "官方" : "导入"}
                  </option>
                ))}
              </Select>
            </Field>
            {pluginMap.get(exportPluginId) && (() => {
              const p = pluginMap.get(exportPluginId)!;
              return (
                <Card variant="subtle" padding="sm">
                  <div className="zf-asset-counts-row">
                    <Badge variant="neutral">工作流 {p.workflow_count}</Badge>
                    <Badge variant="neutral">智能体 {p.agent_count}</Badge>
                    <Badge variant="neutral">Skill {p.skill_count}</Badge>
                    <Badge variant="neutral">MCP {p.mcp_count}</Badge>
                    <Badge variant="neutral">Hook {p.hook_count}</Badge>
                    <Badge variant="neutral">模板 {p.template_count}</Badge>
                  </div>
                </Card>
              );
            })()}
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 10, marginTop: 8 }}>
            <div className="zf-form-grid-2">
              <Field label="插件名（命名空间前缀）">
                <Input className="zf-mono" value={expId} onChange={(e) => setExpId(e.target.value)} placeholder="my-team-pack" />
              </Field>
              <Field label="版本">
                <Input className="zf-mono" value={expVersion} onChange={(e) => setExpVersion(e.target.value)} placeholder="1.0.0" />
              </Field>
            </div>
            <Field label="显示名称">
              <Input value={expName} onChange={(e) => setExpName(e.target.value)} />
            </Field>
            <Field label="简介">
              <Textarea rows={2} value={expDesc} onChange={(e) => setExpDesc(e.target.value)} placeholder="导出后自动递归收集依赖的 Agent / Skill / MCP / Hook / 模板，确保自包含" />
            </Field>

            <Field label={`勾选工作流 (${expWfIds.length})`}>
              <div className="zf-export-check-list">
                {customWorkflowsForExport.length === 0 ? (
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>暂无本地自定义工作流</span>
                ) : (
                  customWorkflowsForExport.map((w) => (
                    <label key={w.id} className="zf-export-check-row">
                      <input type="checkbox" checked={expWfIds.includes(w.id)} onChange={() => toggleId(setExpWfIds, w.id)} />
                      <span>{w.name}</span>
                      <code className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>{w.id}@{w.version}</code>
                    </label>
                  ))
                )}
              </div>
            </Field>

            <Field label={`勾选智能体 (${expAgentIds.length})`}>
              <div className="zf-export-check-list">
                {customAgentsForExport.length === 0 ? (
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>暂无本地自定义智能体</span>
                ) : (
                  customAgentsForExport.map((a) => (
                    <label key={a.id} className="zf-export-check-row">
                      <input type="checkbox" checked={expAgentIds.includes(a.id)} onChange={() => toggleId(setExpAgentIds, a.id)} />
                      <span>{a.name}</span>
                      <code className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>{a.id}</code>
                    </label>
                  ))
                )}
              </div>
            </Field>

            {(customSkillsForExport.length > 0 || customMcpsForExport.length > 0) && (
              <div className="zf-form-grid-2">
                <Field label={`附加 Skill (${expSkillIds.length})`}>
                  <div className="zf-export-check-list">
                    {customSkillsForExport.map((s) => (
                      <label key={s.id} className="zf-export-check-row">
                        <input type="checkbox" checked={expSkillIds.includes(s.id)} onChange={() => toggleId(setExpSkillIds, s.id)} />
                        <span>{s.name}</span>
                      </label>
                    ))}
                  </div>
                </Field>
                <Field label={`附加 MCP (${expMcpIds.length})`}>
                  <div className="zf-export-check-list">
                    {customMcpsForExport.map((m) => (
                      <label key={m.id} className="zf-export-check-row">
                        <input type="checkbox" checked={expMcpIds.includes(m.id)} onChange={() => toggleId(setExpMcpIds, m.id)} />
                        <span>{m.name}</span>
                      </label>
                    ))}
                  </div>
                </Field>
              </div>
            )}
          </div>
        )}
      </Modal>

      {/* 从插件智能体派生自定义智能体抽屉 */}
      <InlineAgentDrawer
        open={cloneDrawerAgent !== null}
        mode="clone"
        sourceAgent={cloneDrawerAgent}
        runtimeConfigs={runtimeConfigs}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setCloneDrawerAgent(null)}
        onSaved={(_saved, nextAgents) => {
          onAgentsUpdated?.(nextAgents);
          void onRefreshAssets();
        }}
      />

      {isRemote && remotePickerMode && (
        <RemotePathPickerModal
          open={true}
          onClose={() => setRemotePickerMode(null)}
          mode={remotePickerMode}
          title={
            remotePickerMode === "directory"
              ? "选择远端资产插件目录（含 zfw.toml）"
              : "选择远端 .zfw 资产插件包"
          }
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => {
            setRemotePickerMode(null);
            void doImport(picked);
          }}
        />
      )}
    </div>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  BookOpen,
  Bot,
  FileCode2,
  FileInput,
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Lock,
  Package,
  Play,
  Plug,
  Send,
  ShieldCheck,
  Trash2,
  Workflow,
} from "lucide-react";
import { api } from "../api";
import { PushAssetModal } from "../components/remote/PushAssetModal";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../stores/hostStore";
import { AssetListPane } from "../components/config/AssetListPane";
import {
  getWorkflowOrigin,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
import { WorkflowPreviewCanvas } from "../components/studio/WorkflowPreviewCanvas";
import type { EdgeRoute, LayoutDirection } from "../components/studio/canvas/types";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  inferNodeKind,
  normalizeAgentId,
  parseLayoutJson,
  resolveAgentProfile,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  CodeBlock,
  EmptyState,
  Field,
  FollowRuntimeIcon,
  ListItem,
  Modal,
  ModelBrandIcon,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelHeader,
  RuntimeBrandIcon,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  Tabs,
  toast,
} from "../components/ui";
import {
  isSameBrandAsRuntime,
  resolveModelDisplayInfo,
  resolveNodeEffectiveRuntime,
} from "../utils/runtimeDisplay";
import { useI18n } from "../i18n";
import { getSessionDisplayTitle } from "../utils/sessionTitle";
import { detectPlaintextSecretsInYaml } from "../utils/remoteSecretSanitize";
import type {
  AgentProfile,
  AssetMarketCatalog,
  AssetPluginSummary,
  AssetWorkflow,
  FlowOverview,
  FlowRecord,
  HostId,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkspaceRecord,
} from "../types";
import { AgentsView } from "./AgentsView";
import { AssetPackagesView, type AssetJumpTargetTab } from "./AssetPackagesView";
import { McpView } from "./McpView";
import { SkillsView } from "./SkillsView";
import { TemplatesView } from "./TemplatesView";

export type AssetsSection = "workflows" | "agents" | "skills" | "mcps" | "templates" | "packages";

interface Props {
  initialSection?: AssetsSection;
  leadingSlot?: ReactNode;
  catalog: AssetMarketCatalog;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  hasWorkspace: boolean;
  defaultHostId?: HostId;
  defaultWorkspaceId?: string | null;
  isRemote?: boolean;
  remoteLabel?: string | null;
  onRefreshAssets: () => Promise<void>;
  onInstantiate: (
    marketId: string,
    version: string,
    targetHostId?: HostId,
    targetWsId?: string
  ) => Promise<void>;
  onOpenInStudio?: (entryKey: string) => void;
  onAgentsUpdated: (next: AgentProfile[]) => void;
  onSharedSkillsUpdated: (next: SharedSkill[]) => void;
  onSharedMcpsUpdated: (next: SharedMcpServer[]) => void;
}

type WorkflowPreviewTab = "graph" | "detail" | "yaml";

// 已进入终态的工作流终止状态（不再存在运行中任务）
const ENDED_FLOW_STATUSES = new Set(["completed", "archived", "failed", "cancelled"]);

/** 取工作流 ID 的全部匹配候选（含去掉命名空间后的本地 ID） */
function workflowIdCandidates(wf: AssetWorkflow): string[] {
  const keys = new Set<string>();
  for (const raw of [wf.id, wf.local_id]) {
    const value = (raw || "").trim();
    if (!value) continue;
    keys.add(value);
    const sep = value.indexOf(":");
    if (sep >= 0) {
      const local = value.slice(sep + 1).trim();
      if (local) keys.add(local);
    }
  }
  return Array.from(keys);
}

/** 判断任务（Flow）是否正引用指定工作流（ID 与版本同时匹配） */
function flowUsesWorkflow(flow: FlowRecord, wf: AssetWorkflow): boolean {
  const flowWfId = (flow.workflow_id || "").trim();
  if (!flowWfId) return false;
  const candidates = workflowIdCandidates(wf);
  const sep = flowWfId.indexOf(":");
  const bareFlowWfId = sep >= 0 ? flowWfId.slice(sep + 1).trim() : flowWfId;
  if (!candidates.includes(flowWfId) && !candidates.includes(bareFlowWfId)) {
    return false;
  }
  const flowVer = (flow.workflow_version || "").trim();
  const wfVer = (wf.version || "").trim();
  return !flowVer || !wfVer || flowVer === wfVer;
}

/** 任务是否仍未结束（可能仍在使用工作流运行） */
function isFlowUnfinished(o: FlowOverview): boolean {
  return !ENDED_FLOW_STATUSES.has(o.flow.status);
}

/** 任务是否处于运行态 */
function isFlowRunning(o: FlowOverview): boolean {
  return (
    o.flow.status === "running" ||
    o.flow.status === "waiting_approval" ||
    o.orchestrator_busy ||
    o.running_nodes > 0 ||
    o.active_nodes.length > 0
  );
}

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
  runtimeConfigs,
  sharedRuntime,
  sharedModel,
  depth = 0,
}: {
  nodes: StudioNodeData[];
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedRuntime?: string | null;
  sharedModel?: string | null;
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
        const effectiveRt = resolveNodeEffectiveRuntime({
          nodeRuntime: isWf ? n.workflow?.orchestrator?.runtime : n.runtime,
          agentRuntime: resolvedAgent?.runtime_id,
          sharedRuntime,
          runtimeConfigs,
        });
        const explicitModelId =
          (isWf ? n.workflow?.orchestrator?.model : n.model) ??
          resolvedAgent?.model_id ??
          sharedModel ??
          null;
        const modelInfo = explicitModelId
          ? resolveModelDisplayInfo(runtimeConfigs, effectiveRt.runtimeId, explicitModelId)
          : null;
        return (
          <Card
            key={`${depth}-${n.id}`}
            variant="default"
            padding="xs"
            radius="md"
            className="zf-market-node-item"
          >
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
              <span
                className="zf-market-node-item-agent"
                style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: 3 }}>
                  <Bot size={11} /> {agentLabel}
                </span>
                <span
                  style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
                  title={
                    effectiveRt.isFollow
                      ? "运行时：跟随会话"
                      : `运行时：${effectiveRt.displayName}${
                          modelInfo ? ` · 模型：${modelInfo.tooltip}` : ""
                        }`
                  }
                >
                  <span>·</span>
                  {effectiveRt.isFollow || !effectiveRt.runtimeId ? (
                    <FollowRuntimeIcon size={11} />
                  ) : (
                    <RuntimeBrandIcon runtimeId={effectiveRt.runtimeId} size={11} />
                  )}
                  <span>{effectiveRt.displayName}</span>
                  {modelInfo && (
                    <>
                      <span>·</span>
                      {(!effectiveRt.runtimeId ||
                        !isSameBrandAsRuntime(
                          effectiveRt.runtimeId,
                          explicitModelId,
                          modelInfo.label
                        )) && (
                        <ModelBrandIcon
                          modelId={explicitModelId}
                          modelName={modelInfo.label}
                          size={11}
                        />
                      )}
                      <span className={modelInfo.isFriendly ? undefined : "zf-mono"}>
                        {modelInfo.label}
                      </span>
                    </>
                  )}
                </span>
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
              <NodeDetailList
                nodes={n.workflow.nodes}
                agents={agents}
                runtimeConfigs={runtimeConfigs}
                sharedRuntime={sharedRuntime}
                sharedModel={sharedModel}
                depth={depth + 1}
              />
            )}
          </Card>
        );
      })}
    </div>
  );
}

function sourceBadgeLabel(sourceKind: string, pluginId: string | null): string {
  switch (sourceKind) {
    case "official_plugin":
      return `官方资产包 · ${pluginId ?? ""}`;
    case "imported_plugin":
      return `导入资产包 · ${pluginId ?? ""}`;
    case "builtin":
      return "核心内置";
    default:
      return "自定义";
  }
}

/**
 * 资产中心（取代旧版资产集市）：
 * 统一收纳五类可复用构建资产——工作流 / 智能体 / 技能库 / MCP / 资产包（含在线市场承接位）。
 */
export function MarketView({
  initialSection = "workflows",
  leadingSlot,
  catalog,
  agents,
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  hasWorkspace,
  defaultHostId = LOCAL_HOST_ID,
  defaultWorkspaceId = null,
  isRemote = false,
  remoteLabel,
  onRefreshAssets,
  onInstantiate,
  onOpenInStudio,
  onAgentsUpdated,
  onSharedSkillsUpdated,
  onSharedMcpsUpdated,
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses } = useHostStore();
  const hasRemoteHosts = hosts.length > 0;
  const [section, setSection] = useState<AssetsSection>(initialSection);

  // 工作流跨机推送弹窗状态
  const [pushWfTarget, setPushWfTarget] = useState<AssetWorkflow | null>(null);

  // 工作流显式选择目标主机与项目启动弹窗状态（避免隐式沿用侧栏远端主机）
  const [launchTargetWf, setLaunchTargetWf] = useState<AssetWorkflow | null>(null);
  const [launchHostId, setLaunchHostId] = useState<HostId>(defaultHostId);
  const [launchWsList, setLaunchWsList] = useState<WorkspaceRecord[]>([]);
  const [launchWsId, setLaunchWsId] = useState("");
  const [launchWsLoading, setLaunchWsLoading] = useState(false);
  const [launchingWf, setLaunchingWf] = useState(false);
  const launchHostGenRef = useRef(0);
  const launchHostIdRef = useRef<HostId>(launchHostId);
  launchHostIdRef.current = launchHostId;

  // 跨页签联动跳转筛选上下文（如从「资产包」点进某包的智能体/模板，或从只读项跳回所属资产包）
  const [jumpQuery, setJumpQuery] = useState<Record<AssetJumpTargetTab, string>>({
    workflows: "",
    agents: "",
    skills: "",
    mcps: "",
    templates: "",
  });
  const [jumpOrigin, setJumpOrigin] = useState<Record<AssetJumpTargetTab, AssetOriginFilter>>({
    workflows: "all",
    agents: "all",
    skills: "all",
    mcps: "all",
    templates: "all",
  });
  const [highlightPluginId, setHighlightPluginId] = useState<string | null>(null);

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection]);

  // 工作流页签状态
  const [wfQuery, setWfQuery] = useState("");
  const [wfOriginFilter, setWfOriginFilter] = useState<AssetOriginFilter>("all");
  const [leftPaneWidth, setLeftPaneWidth] = useState<number>(() => {
    try {
      const saved = Number(window.localStorage.getItem("zf.market.leftPaneWidth"));
      if (Number.isFinite(saved) && saved >= 260 && saved <= 620) return saved;
    } catch {
      // 忽略本地存储异常
    }
    return 360;
  });
  const [resizingSplit, setResizingSplit] = useState(false);

  useEffect(() => {
    try {
      window.localStorage.setItem("zf.market.leftPaneWidth", String(Math.round(leftPaneWidth)));
    } catch {
      // 忽略本地存储异常
    }
  }, [leftPaneWidth]);

  const handleResizeStart = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      e.preventDefault();
      const startX = e.clientX;
      const startW = leftPaneWidth;
      setResizingSplit(true);
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onMove = (ev: MouseEvent) => {
        const next = Math.max(260, Math.min(620, startW + (ev.clientX - startX)));
        setLeftPaneWidth(next);
      };
      const onUp = () => {
        setResizingSplit(false);
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
        window.removeEventListener("mousemove", onMove);
        window.removeEventListener("mouseup", onUp);
      };
      window.addEventListener("mousemove", onMove);
      window.addEventListener("mouseup", onUp);
    },
    [leftPaneWidth]
  );

  // 工作流预览状态（原子绑定 entryKey + yaml + layout，杜绝切换竞态导致旧图或空白）
  const [previewWfKey, setPreviewWfKey] = useState("");
  const [previewData, setPreviewData] = useState<{
    entryKey: string;
    yaml: string;
    layout?: Record<string, { x: number; y: number }>;
    layoutDirection?: LayoutDirection;
    layoutEdgeRoutes?: Record<string, EdgeRoute>;
  } | null>(null);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [wfPreviewTab, setWfPreviewTab] = useState<WorkflowPreviewTab>("graph");
  const [deleteTarget, setDeleteTarget] = useState<AssetWorkflow | null>(null);
  // 删除自定义工作流前的二次确认状态（受影响任务检查 + 勾选确认）
  const [deleteRelatedFlows, setDeleteRelatedFlows] = useState<FlowOverview[]>([]);
  const [deleteImpactLoading, setDeleteImpactLoading] = useState(false);
  const [deleteAcknowledged, setDeleteAcknowledged] = useState(false);
  const deleteCheckReqRef = useRef(0);
  const previewReqIdRef = useRef(0);
  const previewCacheRef = useRef<
    Map<
      string,
      {
        yaml: string;
        layoutJson: string | null;
        layout?: Record<string, { x: number; y: number }>;
        layoutDirection?: LayoutDirection;
        layoutEdgeRoutes?: Record<string, EdgeRoute>;
      }
    >
  >(new Map());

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

  const pluginMap = useMemo(() => {
    const map = new Map<string, AssetPluginSummary>();
    for (const p of catalog.plugins) map.set(p.plugin_id, p);
    return map;
  }, [catalog.plugins]);

  const matchesWorkflowQuery = useCallback(
    (w: AssetWorkflow, q: string) =>
      w.id.toLowerCase().includes(q) ||
      w.name.toLowerCase().includes(q) ||
      w.description.toLowerCase().includes(q) ||
      (w.plugin_id ?? "").toLowerCase().includes(q) ||
      w.tags.some((tag) => tag.toLowerCase().includes(q)),
    []
  );

  const visibleWorkflows = useMemo(() => {
    const q = wfQuery.trim().toLowerCase();
    return catalog.workflows.filter((w) => {
      if (wfOriginFilter !== "all" && getWorkflowOrigin(w) !== wfOriginFilter) {
        return false;
      }
      if (!q) return true;
      return matchesWorkflowQuery(w, q);
    });
  }, [catalog.workflows, wfOriginFilter, wfQuery, matchesWorkflowQuery]);

  const previewWf = useMemo(
    () => visibleWorkflows.find((w) => w.entry_key === previewWfKey) ?? null,
    [visibleWorkflows, previewWfKey]
  );

  const loadWorkflowPreview = useCallback(async (wf: AssetWorkflow) => {
    const reqId = ++previewReqIdRef.current;
    setPreviewWfKey(wf.entry_key);
    const cached = previewCacheRef.current.get(wf.entry_key);
    if (cached) {
      setPreviewData({
        entryKey: wf.entry_key,
        yaml: cached.yaml,
        layout: cached.layout,
        layoutDirection: cached.layoutDirection,
        layoutEdgeRoutes: cached.layoutEdgeRoutes,
      });
      setPreviewLoading(false);
    } else {
      setPreviewData(null);
      setPreviewLoading(true);
    }
    try {
      const [raw, layoutJson] = await Promise.all([
        api.marketGetYaml(wf.id, wf.version),
        api.marketGetLayout(wf.id, wf.version).catch(() => null),
      ]);
      if (previewReqIdRef.current !== reqId) return;
      const normalizedLayoutJson = layoutJson ?? null;
      if (
        cached &&
        cached.yaml === raw &&
        cached.layoutJson === normalizedLayoutJson
      ) {
        return;
      }
      const parsedLayoutMeta = parseLayoutJson(normalizedLayoutJson);
      const parsedLayout =
        Object.keys(parsedLayoutMeta.positions).length > 0
          ? parsedLayoutMeta.positions
          : undefined;
      const parsedDirection = normalizedLayoutJson ? parsedLayoutMeta.direction : undefined;
      const parsedEdgeRoutes =
        Object.keys(parsedLayoutMeta.edgeRoutes).length > 0
          ? parsedLayoutMeta.edgeRoutes
          : undefined;
      previewCacheRef.current.set(wf.entry_key, {
        yaml: raw,
        layoutJson: normalizedLayoutJson,
        layout: parsedLayout,
        layoutDirection: parsedDirection,
        layoutEdgeRoutes: parsedEdgeRoutes,
      });
      setPreviewData({
        entryKey: wf.entry_key,
        yaml: raw,
        layout: parsedLayout,
        layoutDirection: parsedDirection,
        layoutEdgeRoutes: parsedEdgeRoutes,
      });
    } catch (e) {
      if (previewReqIdRef.current !== reqId) return;
      if (!cached) {
        setPreviewData(null);
      }
      toast.err(`预览加载失败：${String(e)}`);
    } finally {
      if (previewReqIdRef.current === reqId) setPreviewLoading(false);
    }
  }, []);

  useEffect(() => {
    if (visibleWorkflows.length === 0) {
      if (previewWfKey) {
        setPreviewWfKey("");
        setPreviewData(null);
      }
      return;
    }
    if (!visibleWorkflows.some((w) => w.entry_key === previewWfKey)) {
      void loadWorkflowPreview(visibleWorkflows[0]);
    }
  }, [visibleWorkflows, previewWfKey, loadWorkflowPreview]);

  const activePreviewData =
    previewWf && previewData?.entryKey === previewWf.entry_key ? previewData : null;
  const previewYaml = activePreviewData?.yaml ?? null;
  const previewLayout = activePreviewData?.layout;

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

  const closeDeleteModal = useCallback(() => {
    deleteCheckReqRef.current += 1;
    setDeleteTarget(null);
    setDeleteRelatedFlows([]);
    setDeleteImpactLoading(false);
    setDeleteAcknowledged(false);
  }, []);

  // 点击删除时先检索仍在使用该工作流的未结束任务，供弹窗风险提示与二次确认
  const handleRequestDelete = useCallback((wf: AssetWorkflow) => {
    const reqId = ++deleteCheckReqRef.current;
    setDeleteTarget(wf);
    setDeleteAcknowledged(false);
    setDeleteRelatedFlows([]);
    setDeleteImpactLoading(true);
    void api
      .listAllFlowsOverview()
      .then((list) => {
        if (deleteCheckReqRef.current !== reqId) return;
        const related = list
          .filter((o) => isFlowUnfinished(o) && flowUsesWorkflow(o.flow, wf))
          .sort((a, b) => {
            const runDiff = Number(isFlowRunning(b)) - Number(isFlowRunning(a));
            if (runDiff !== 0) return runDiff;
            return (
              (Date.parse(b.flow.updated_at || b.flow.created_at) || 0) -
              (Date.parse(a.flow.updated_at || a.flow.created_at) || 0)
            );
          });
        setDeleteRelatedFlows(related);
      })
      .catch(() => {
        if (deleteCheckReqRef.current === reqId) setDeleteRelatedFlows([]);
      })
      .finally(() => {
        if (deleteCheckReqRef.current === reqId) setDeleteImpactLoading(false);
      });
  }, []);

  const handleConfirmDelete = async () => {
    if (!deleteTarget || !deleteAcknowledged) return;
    const targetLabel = `${deleteTarget.id}@${deleteTarget.version}`;
    try {
      await api.marketDeleteWorkflow(deleteTarget.id, deleteTarget.version);
      previewCacheRef.current.delete(deleteTarget.entry_key);
      if (previewWfKey === deleteTarget.entry_key) {
        setPreviewWfKey("");
        setPreviewData(null);
      }
      closeDeleteModal();
      await onRefreshAssets();
      toast.ok(`已删除自定义工作流 ${targetLabel}`);
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
      closeDeleteModal();
    }
  };

  const handleInspectPlugin = useCallback((pluginId: string) => {
    setHighlightPluginId(pluginId);
    setSection("packages");
  }, []);

  const handleJumpFromPackage = useCallback((target: AssetJumpTargetTab, pluginId: string) => {
    if (target === "workflows") {
      setWfOriginFilter("plugin");
      setWfQuery(pluginId);
    } else {
      setJumpOrigin((prev) => ({ ...prev, [target]: "plugin" }));
      setJumpQuery((prev) => ({ ...prev, [target]: pluginId }));
    }
    setSection(target);
  }, []);

  const handleRequestLaunch = useCallback(
    (wf: AssetWorkflow) => {
      if (!hasRemoteHosts) {
        if (hasWorkspace) {
          void onInstantiate(wf.id, wf.version);
        }
        return;
      }
      const initialHost =
        defaultHostId !== LOCAL_HOST_ID &&
        (statuses[defaultHostId]?.phase === "connected")
          ? defaultHostId
          : LOCAL_HOST_ID;
      launchHostGenRef.current += 1;
      launchHostIdRef.current = initialHost;
      setLaunchHostId(initialHost);
      setLaunchWsList([]);
      setLaunchWsId(
        initialHost === defaultHostId && defaultWorkspaceId ? defaultWorkspaceId : ""
      );
      setLaunchTargetWf(wf);
    },
    [hasRemoteHosts, hasWorkspace, onInstantiate, defaultHostId, defaultWorkspaceId, statuses]
  );

  // 并发多机推送时的本机 YAML/布局单次缓存（按 entry_key 命中，避免每台主机重复拉取）
  const pushWfAssetCacheRef = useRef<{
    entryKey: string;
    promise: Promise<{ rawYaml: string; layoutJson: string | null }>;
  } | null>(null);

  useEffect(() => {
    if (!pushWfTarget) {
      pushWfAssetCacheRef.current = null;
    }
  }, [pushWfTarget]);

  const launchHostOnline = useMemo(() => {
    if (launchHostId === LOCAL_HOST_ID) return true;
    const st = statuses[launchHostId] ?? makeDisconnectedHostStatus(launchHostId);
    return st.phase === "connected";
  }, [launchHostId, statuses]);

  // 打开启动弹窗或切换目标主机时拉取目标主机的工作区列表（仅依赖派生布尔值，防无关主机心跳重拉）
  useEffect(() => {
    if (!launchTargetWf) return;
    const targetHostId = launchHostId;
    if (!launchHostOnline) {
      setLaunchWsList([]);
      setLaunchWsId("");
      setLaunchWsLoading(false);
      return;
    }
    const gen = ++launchHostGenRef.current;
    setLaunchWsLoading(true);
    void api
      .forHost(targetHostId)
      .listWorkspaces()
      .then((list) => {
        if (launchHostGenRef.current !== gen || launchHostIdRef.current !== targetHostId) return;
        setLaunchWsList(list);
        setLaunchWsId((prev) =>
          prev && list.some((w) => w.id === prev) ? prev : list[0]?.id ?? ""
        );
      })
      .catch((e) => {
        if (launchHostGenRef.current === gen && launchHostIdRef.current === targetHostId) {
          setLaunchWsList([]);
          setLaunchWsId("");
          toast.err(`读取目标主机项目列表失败：${String(e)}`);
        }
      })
      .finally(() => {
        if (launchHostGenRef.current === gen && launchHostIdRef.current === targetHostId) {
          setLaunchWsLoading(false);
        }
      });
  }, [launchTargetWf, launchHostId, launchHostOnline]);

  const handleConfirmLaunch = async () => {
    if (!launchTargetWf || !launchWsId) return;
    setLaunchingWf(true);
    try {
      await onInstantiate(launchTargetWf.id, launchTargetWf.version, launchHostId, launchWsId);
      setLaunchTargetWf(null);
    } catch (e) {
      toast.err(`启动失败：${String(e)}`);
    } finally {
      setLaunchingWf(false);
    }
  };

  const handlePushWorkflowToHost = useCallback(
    async (targetHostId: HostId) => {
      if (!pushWfTarget) throw new Error("未选择工作流");
      // 复用同一次弹窗会话内拉取的本机 YAML 与布局，避免多机并发重复读取
      let cached = pushWfAssetCacheRef.current;
      if (!cached || cached.entryKey !== pushWfTarget.entry_key) {
        const promise = Promise.all([
          api.marketGetYaml(pushWfTarget.id, pushWfTarget.version),
          api.marketGetLayout(pushWfTarget.id, pushWfTarget.version).catch(() => null),
        ])
          .then(([rawYaml, layoutJson]) => ({ rawYaml, layoutJson }))
          .catch((err) => {
            // 拉取失败时清除 rejected 缓存，确保「重试失败项」能够重新发起请求
            if (pushWfAssetCacheRef.current?.promise === promise) {
              pushWfAssetCacheRef.current = null;
            }
            throw err;
          });
        cached = { entryKey: pushWfTarget.entry_key, promise };
        pushWfAssetCacheRef.current = cached;
      }
      const { rawYaml, layoutJson } = await cached.promise;
      if (targetHostId !== LOCAL_HOST_ID) {
        const secretFindings = detectPlaintextSecretsInYaml(rawYaml);
        if (secretFindings.length > 0) {
          throw new Error(
            `检测到疑似明文凭据（${secretFindings.slice(0, 3).join("；")}${secretFindings.length > 3 ? ` 等 ${secretFindings.length} 处` : ""}），已拦截跨机推送，请改用 \${ENV} 或 vault: 引用`
          );
        }
      }
      const hostApi = api.forHost(targetHostId);
      const check = await hostApi.validateWorkflowYaml(rawYaml);
      if (!check.valid) {
        throw new Error(`远端校验未通过：${check.error || "未知错误"}`);
      }
      await hostApi.marketPublishFromYaml(
        pushWfTarget.id,
        pushWfTarget.name || pushWfTarget.id,
        pushWfTarget.version || "1.0.0",
        pushWfTarget.description ?? "",
        pushWfTarget.tags?.length ? pushWfTarget.tags : ["market-push"],
        rawYaml,
        layoutJson ?? null
      );
    },
    [pushWfTarget]
  );

  const navItems = [
    {
      value: "workflows" as const,
      label: t("assets.tabWorkflows"),
      icon: <Workflow size={14} strokeWidth={1.5} />,
      count: catalog.workflows.length > 0 ? String(catalog.workflows.length) : undefined,
    },
    {
      value: "agents" as const,
      label: t("assets.tabAgents"),
      icon: <Bot size={14} strokeWidth={1.5} />,
      count: agents.length > 0 ? String(agents.length) : undefined,
    },
    {
      value: "skills" as const,
      label: t("assets.tabSkills"),
      icon: <BookOpen size={14} strokeWidth={1.5} />,
      count: sharedSkills.length > 0 ? String(sharedSkills.length) : undefined,
    },
    {
      value: "mcps" as const,
      label: t("assets.tabMcps"),
      icon: <Plug size={14} strokeWidth={1.5} />,
      count: sharedMcps.length > 0 ? String(sharedMcps.length) : undefined,
    },
    {
      value: "templates" as const,
      label: t("assets.tabTemplates"),
      icon: <FileText size={14} strokeWidth={1.5} />,
      count: catalog.templates.length > 0 ? String(catalog.templates.length) : undefined,
    },
    {
      value: "packages" as const,
      label: t("assets.tabPackages"),
      icon: <Package size={14} strokeWidth={1.5} />,
      count: catalog.plugins.length > 0 ? String(catalog.plugins.length) : undefined,
    },
  ];

  return (
    <Sheet className="zf-market-sheet" ariaLabel={t("nav.market")}>
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        left={
          <div className="zf-head-identity" data-tauri-drag-region>
            <Layers size={15} strokeWidth={1.5} className="zf-head-identity-icon" />
            <span className="zf-sheet-header-title">{t("nav.market")}</span>
          </div>
        }
      />

      {/* 纸页顶部的无边框分段导航条：彻底去除纸内左竖轨十字交叉线 */}
      <div className="zf-subnav-bar is-full">
        <div className="zf-subnav-inner-full">
          <Tabs<AssetsSection>
            variant="quiet"
            ariaLabel="资产中心分类"
            value={section}
            onChange={(next) => {
              setSection(next);
              if (next !== "packages") setHighlightPluginId(null);
            }}
            items={navItems}
          />
        </div>
      </div>

      <div className="zf-market-content">
        {section === "workflows" && (
          <div className={`zf-market-split ${resizingSplit ? "is-resizing" : ""}`.trim()}>
            <AssetListPane
              title={t("assets.tabWorkflows")}
              icon={<Workflow size={14} strokeWidth={1.5} />}
              panelClassName="zf-market-list-panel"
              panelStyle={{ flex: `0 0 ${Math.round(leftPaneWidth)}px`, width: Math.round(leftPaneWidth) }}
              bodyClassName="zf-market-list-body"
              items={catalog.workflows}
              query={wfQuery}
              onQueryChange={setWfQuery}
              searchPlaceholder="搜索工作流名称、ID 或标签"
              matchesQuery={matchesWorkflowQuery}
              originFilter={wfOriginFilter}
              onOriginFilterChange={setWfOriginFilter}
              getOrigin={getWorkflowOrigin}
              getPluginId={(w) => resolveAssetPluginId(w.id, w.plugin_id)}
              originLabels={originLabels}
              emptyIcon={<Workflow size={18} strokeWidth={1.5} />}
              emptyTitle="无匹配工作流"
              renderItem={(w, origin) => {
                const isSelected = previewWfKey === w.entry_key;
                const readonly = w.readonly || isReadonlyOrigin(origin);
                return (
                  <ListItem
                    key={w.entry_key}
                    bordered
                    selected={isSelected}
                    onClick={() => void loadWorkflowPreview(w)}
                    title={
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                        <span className="zf-truncate">{w.name}</span>
                        <span className="zf-mono zf-text-2xs zf-text-faint" style={{ flexShrink: 0 }}>
                          v{w.version}
                        </span>
                      </span>
                    }
                    subtitle={renderNamespacedId(w.id)}
                    trailing={
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                        <Button
                          variant="secondary"
                          size="xs"
                          disabled={!hasRemoteHosts && !hasWorkspace}
                          title={
                            hasRemoteHosts
                              ? "选择目标主机与项目并启动"
                              : hasWorkspace
                                ? "在当前项目中启动"
                                : "请先添加项目"
                          }
                          onClick={() => handleRequestLaunch(w)}
                        >
                          <Play size={11} strokeWidth={1.5} /> {t("market.start")}
                        </Button>
                        {readonly ? (
                          <Lock size={12} strokeWidth={1.5} style={{ color: "var(--zf-text-faint)" }} />
                        ) : (
                          <Button
                            variant="ghost"
                            size="icon"
                            title="删除"
                            aria-label="删除"
                            onClick={() => handleRequestDelete(w)}
                          >
                            <Trash2 size={13} strokeWidth={1.5} />
                          </Button>
                        )}
                      </div>
                    }
                  />
                );
              }}
            />

            <div
              className={`zf-split-resizer ${resizingSplit ? "is-dragging" : ""}`.trim()}
              role="separator"
              aria-orientation="vertical"
              title="拖拽调整宽度（双击重置）"
              onMouseDown={handleResizeStart}
              onDoubleClick={() => setLeftPaneWidth(360)}
            />

            <Panel className="zf-market-preview-panel">
              <PanelHeader
                title={previewWf ? previewWf.name : "预览"}
                icon={<Workflow size={14} strokeWidth={1.5} />}
                actions={
                  previewWf ? (
                    <SegmentedControl<WorkflowPreviewTab>
                      value={wfPreviewTab}
                      onChange={setWfPreviewTab}
                      options={[
                        { value: "graph", label: "流程图", icon: <Workflow size={12} strokeWidth={1.5} /> },
                        { value: "detail", label: "详情", icon: <Layers size={12} strokeWidth={1.5} /> },
                        { value: "yaml", label: "YAML", icon: <FileCode2 size={12} strokeWidth={1.5} /> },
                      ]}
                    />
                  ) : undefined
                }
              />

              {previewWf ? (
                <>
                  <div className="zf-market-preview-meta" style={{ alignItems: "center", padding: "8px 16px" }}>
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        minWidth: 0,
                        flex: 1,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-muted)",
                      }}
                    >
                      {previewDoc && (
                        <span className="zf-tabular" style={{ whiteSpace: "nowrap" }}>
                          {previewStats.taskCount} 任务
                          {previewStats.subflowCount > 0 ? ` · ${previewStats.subflowCount} 子流程` : ""}
                        </span>
                      )}
                      <span>·</span>
                      <span style={{ whiteSpace: "nowrap" }}>
                        {previewWf.readonly ? "只读模板" : "可编辑"}
                      </span>
                    </div>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                      {previewWf.plugin_id && (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => handleInspectPlugin(previewWf.plugin_id!)}
                        >
                          <Package size={13} strokeWidth={1.5} /> {t("assets.viewPackage")}
                        </Button>
                      )}
                      {hasRemoteHosts && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => setPushWfTarget(previewWf)}
                        >
                          <Send size={13} strokeWidth={1.5} /> {t("assets.pushToHost")}
                        </Button>
                      )}
                      {onOpenInStudio && (
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => onOpenInStudio(previewWf.entry_key)}
                        >
                          <Workflow size={13} strokeWidth={1.5} />
                          {previewWf.readonly
                            ? t("market.openInStudioView")
                            : t("market.openInStudioEdit")}
                        </Button>
                      )}
                    </div>
                  </div>

                  <div className="zf-market-preview-body">
                    {previewLoading && !previewYaml ? (
                      <EmptyState icon={<Workflow size={18} />} title="正在加载工作流预览…" />
                    ) : wfPreviewTab === "graph" ? (
                      previewDoc ? (
                        <WorkflowPreviewCanvas
                          key={previewWf.entry_key}
                          doc={previewDoc}
                          layoutPositions={previewLayout}
                          layoutDirection={activePreviewData?.layoutDirection}
                          layoutEdgeRoutes={activePreviewData?.layoutEdgeRoutes}
                          agents={agents}
                          runtimeConfigs={runtimeConfigs}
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
                                <Package size={12} /> 所属资产包清单
                              </div>
                              <div className="zf-asset-counts-row">
                                <Badge variant="neutral">工作流 {p.workflow_count}</Badge>
                                <Badge variant="neutral">智能体 {p.agent_count}</Badge>
                                <Badge variant="neutral">技能 {p.skill_count}</Badge>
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
                            <NodeDetailList
                              nodes={previewDoc.nodes ?? []}
                              agents={agents}
                              runtimeConfigs={runtimeConfigs}
                              sharedRuntime={previewDoc.shared?.runtime}
                              sharedModel={previewDoc.shared?.model}
                            />
                          </div>
                        )}
                      </div>
                    ) : previewYaml ? (
                      <div className="zf-market-preview-yaml">
                        <CodeBlock
                          fill
                          title={`${previewWf.id}@${previewWf.version}.zf.yaml`}
                          language="yaml"
                          code={previewYaml}
                        />
                      </div>
                    ) : (
                      <EmptyState icon={<FileCode2 size={18} />} title="暂无 YAML 内容" />
                    )}
                  </div>
                </>
              ) : (
                <PanelBody>
                  <EmptyState icon={<Workflow size={18} />} title="点击左侧工作流即可预览" />
                </PanelBody>
              )}
            </Panel>
          </div>
        )}

        {section === "agents" && (
          <AgentsView
            agents={agents}
            runtimeConfigs={runtimeConfigs}
            sharedSkills={sharedSkills}
            sharedMcps={sharedMcps}
            onUpdated={onAgentsUpdated}
            initialQuery={jumpQuery.agents}
            initialOriginFilter={jumpOrigin.agents}
            onInspectPlugin={handleInspectPlugin}
          />
        )}

        {section === "skills" && (
          <SkillsView
            skills={sharedSkills}
            onUpdated={onSharedSkillsUpdated}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
            initialQuery={jumpQuery.skills}
            initialOriginFilter={jumpOrigin.skills}
            onInspectPlugin={handleInspectPlugin}
          />
        )}

        {section === "mcps" && (
          <McpView
            mcps={sharedMcps}
            onUpdated={onSharedMcpsUpdated}
            isRemote={isRemote}
            initialQuery={jumpQuery.mcps}
            initialOriginFilter={jumpOrigin.mcps}
            onInspectPlugin={handleInspectPlugin}
          />
        )}

        {section === "templates" && (
          <TemplatesView
            templates={catalog.templates}
            onRefreshAssets={onRefreshAssets}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
            initialQuery={jumpQuery.templates}
            initialOriginFilter={jumpOrigin.templates}
            onInspectPlugin={handleInspectPlugin}
          />
        )}

        {section === "packages" && (
          <AssetPackagesView
            catalog={catalog}
            sharedSkills={sharedSkills}
            sharedMcps={sharedMcps}
            isRemote={isRemote}
            remoteLabel={remoteLabel}
            highlightPluginId={highlightPluginId}
            onRefreshAssets={onRefreshAssets}
            onJumpToAssetTab={handleJumpFromPackage}
          />
        )}
      </div>

      {/* 删除自定义工作流二次确认 */}
      <Modal
        open={Boolean(deleteTarget)}
        onClose={closeDeleteModal}
        title="删除自定义工作流"
        footer={
          <>
            <Button variant="ghost" onClick={closeDeleteModal}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="danger"
              disabled={deleteImpactLoading || !deleteAcknowledged}
              onClick={() => void handleConfirmDelete()}
            >
              {t("common.delete")}
            </Button>
          </>
        }
      >
        {(() => {
          const runningFlows = deleteRelatedFlows.filter(isFlowRunning);
          const previewTitles = deleteRelatedFlows
            .slice(0, 3)
            .map((o) => getSessionDisplayTitle(o.flow));
          const moreCount = deleteRelatedFlows.length - previewTitles.length;
          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
              <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
                确定删除自定义工作流{" "}
                <strong className="zf-mono">
                  {deleteTarget?.id}@{deleteTarget?.version}
                </strong>
                ？删除后该工作流模板将从资产中心永久移除，且不可恢复。
              </div>
              {deleteImpactLoading ? (
                <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                  正在检查仍在使用该工作流的任务…
                </div>
              ) : deleteRelatedFlows.length > 0 ? (
                <>
                  <NoticeBanner
                    tone="warn"
                    icon={<AlertTriangle size={14} strokeWidth={1.5} />}
                  >
                    {runningFlows.length > 0
                      ? `检测到 ${runningFlows.length} 个任务正在使用该工作流运行`
                      : `检测到 ${deleteRelatedFlows.length} 个未结束任务仍在使用该工作流`}
                    ：{previewTitles.join("、")}
                    {moreCount > 0 ? ` 等 ${deleteRelatedFlows.length} 个任务` : ""}
                    。删除模板不会中断已启动的任务，但之后将无法再基于该模板启动新任务。
                  </NoticeBanner>
                  <Checkbox
                    checked={deleteAcknowledged}
                    onChange={setDeleteAcknowledged}
                    label={
                      runningFlows.length > 0
                        ? `我已知晓有 ${runningFlows.length} 个任务正在使用该工作流运行，仍要删除`
                        : "我已知晓仍有未结束任务关联该工作流，仍要删除"
                    }
                  />
                </>
              ) : (
                <Checkbox
                  checked={deleteAcknowledged}
                  onChange={setDeleteAcknowledged}
                  label="我已知晓：删除后不可恢复"
                />
              )}
            </div>
          );
        })()}
      </Modal>
      {/* 推送工作流到多台在线主机 */}
      {pushWfTarget && (
        <PushAssetModal
          open={Boolean(pushWfTarget)}
          onClose={() => setPushWfTarget(null)}
          title="推送工作流到主机"
          assetLabel={`${pushWfTarget.name} (${pushWfTarget.id}@${pushWfTarget.version})`}
          description="推送工作流与画布布局到所选主机（同版本覆盖，含明文凭据自动拦截）。"
          onPushToHost={handlePushWorkflowToHost}
          onAnySucceeded={(succeededIds) => {
            if (succeededIds.includes(LOCAL_HOST_ID)) {
              void onRefreshAssets();
            }
          }}
        />
      )}

      {/* 显式选择目标主机与项目启动工作流 */}
      <Modal
        open={Boolean(launchTargetWf)}
        onClose={() => {
          if (!launchingWf) setLaunchTargetWf(null);
        }}
        title="启动工作流"
        subtitle={
          launchTargetWf
            ? `${launchTargetWf.name} (${launchTargetWf.id}@${launchTargetWf.version})`
            : undefined
        }
        size="md"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={launchingWf}
              onClick={() => setLaunchTargetWf(null)}
            >
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={launchingWf || launchWsLoading || !launchWsId}
              onClick={() => void handleConfirmLaunch()}
            >
              <Play size={13} strokeWidth={1.5} /> {launchingWf ? "启动中…" : "启动并打开"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="目标主机">
            <Select
              value={launchHostId}
              onValueChange={(next) => {
                launchHostIdRef.current = next;
                setLaunchHostId(next);
                setLaunchWsId("");
              }}
              options={[
                { value: LOCAL_HOST_ID, label: "本机" },
                ...hosts.map((h) => {
                  const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
                  return {
                    value: h.id,
                    label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
                    disabled: st.phase !== "connected",
                  };
                }),
              ]}
            />
          </Field>
          <Field
            label="目标项目"
            hint={
              launchWsLoading
                ? "正在读取目标主机项目列表…"
                : launchWsList.length === 0
                  ? "该主机暂无已绑定项目，请先在左侧添加项目"
                  : undefined
            }
          >
            <Select
              value={launchWsId}
              disabled={launchWsLoading || launchWsList.length === 0}
              onValueChange={setLaunchWsId}
              options={
                launchWsList.length === 0
                  ? [{ value: "", label: "暂无可用项目" }]
                  : launchWsList.map((ws) => ({
                      value: ws.id,
                      label: ws.name,
                      textLabel: `${ws.name} ${ws.root_path}`,
                      meta: ws.root_path,
                    }))
              }
            />
          </Field>
        </div>
      </Modal>
    </Sheet>
  );
}

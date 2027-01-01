import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  Background,
  BackgroundVariant,
  ControlButton,
  Controls,
  MiniMap,
  ReactFlow,
  SelectionMode,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type EdgeChange,
  type FinalConnectionState,
  type Node,
  type NodeChange,
  type OnConnectStartParams,
  type ReactFlowInstance,
  type Viewport,
} from "@xyflow/react";
import yaml from "js-yaml";
import {
  AlignLeft,
  AlertCircle,
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Code2,
  Copy,
  CornerUpLeft,
  FilePlus2,
  FolderTree,
  GitBranch,
  ImageDown,
  Layers,
  LayoutGrid,
  Loader2,
  Lock,
  Maximize2,
  Package,
  Pencil,
  Play,
  Plus,
  Redo2,
  RotateCcw,
  SlidersHorizontal,
  Trash2,
  Undo2,
  Upload,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import { attachContextMenu, copyTextWithFeedback } from "../components/context-menu";
import { InlineAgentDrawer } from "../components/config/InlineAgentDrawer";
import {
  FlowLaunchForm,
  applyOrchestrationModeOverride,
  buildDefaultInputValues,
  extractWorkflowInputs,
  findMissingRequiredInputs,
  formatMissingRequiredInputs,
  serializeLaunchInputs,
} from "../components/flow/FlowLaunchForm";
import { EdgeInspectorPanel } from "../components/studio/EdgeInspectorPanel";
import { NodeInspectorPanel } from "../components/studio/NodeInspectorPanel";
import { PackageAssetsPane } from "../components/studio/PackageAssetsPane";
import { StudioCopilotDrawer } from "../components/studio/StudioCopilotDrawer";
import {
  bindStudioCopilotSessionWorkflow,
  setStudioCopilotCurrentWorkflow,
  setStudioCopilotOpen,
  useStudioCopilot,
} from "../components/studio/studioCopilotStore";
import {
  resolveFlowEdgeMarkerToneFromColor,
  resolveFlowEdgeMarkerUrl,
} from "../components/studio/FlowEdgeMarkerDefs";
import {
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../components/studio/StudioFlowEdge";
import {
  StudioFlowNode,
  type StudioFlowNodeData,
} from "../components/studio/StudioFlowNode";
import {
  computeStudioLayout,
  estimateStudioNodeSize,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../components/studio/studioLayout";
import { CanvasFloatingControls } from "../components/studio/canvas/CanvasFloatingControls";
import {
  assignBackEdgeLanes,
  buildFallbackEdgeRoute,
  computeFocusSets,
  midpointOfPolyline,
  resolveEdgeLabelPositions,
} from "../components/studio/canvas/edgeRouter";
import { computeElkLayout } from "../components/studio/canvas/elkLayout";
import {
  alignNodeRects,
  cloneNodeSelection,
  distributeNodeRects,
  findOpenNodePosition,
  pushDownstreamPositions,
} from "../components/studio/canvas/layoutOps";
import { QuickConnectMenu } from "../components/studio/canvas/QuickConnectMenu";
import { computeSnapPosition } from "../components/studio/canvas/snapGuides";
import { SnapGuidesOverlay } from "../components/studio/canvas/SnapGuidesOverlay";
import type {
  AlignMode,
  CanvasHistorySnapshot,
  DistributeAxis,
  EdgeRoute,
  LayoutDirection,
  NodeRect,
  Point,
  SnapGuide,
} from "../components/studio/canvas/types";
import { useCanvasHistory } from "../components/studio/canvas/useCanvasHistory";
import {
  applyScopeGraph,
  buildNewWorkflowYaml,
  collectAllArtifactRefs,
  createDefaultSubWorkflow,
  createStarterCanvasYaml,
  DEFAULT_ORCHESTRATOR_AGENT,
  DEFAULT_WORKER_AGENT,
  defaultOutputsForKind,
  dumpWorkflowYaml,
  ensureScopeControlNodes,
  getScopeContainer,
  inferNodeKind,
  isBuiltinWorkflowEntry,
  isBuiltinWorkflowId,
  isReadonlyPluginWorkflowId,
  isValidSlug,
  lintWorkflowDoc,
  normalizeAgentId,
  parseLayoutJson,
  posKey,
  resolveAgentProfile,
  rewritePlanSourceRefsRecursive,
  sanitizeWorkflowDoc,
  sanitizeWorkflowYaml,
  serializeLayoutJson,
  serializeLayoutSignature,
  splitNamespacedId,
  suggestForkWorkflowIdentity,
  type StudioDiagnostic,
  type StudioEdgeData,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "../components/studio/studioModel";
import { StudioWorkflowSwitcher } from "../components/studio/StudioWorkflowSwitcher";
import { WorkflowInspectorPanel } from "../components/studio/WorkflowInspectorPanel";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  PanelBody,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  SheetSplitResizer,
  Textarea,
  HorizontalScrollStrip,
  toast,
} from "../components/ui";
import { useTheme } from "../theme/ThemeProvider";
import {
  LOCAL_HOST_ID,
  getHostStatus,
  makeDisconnectedHostStatus,
  refreshHostRuntimes,
  useHostStore,
} from "../stores/hostStore";
import { resolveHostDisplayName } from "../components/remote/HostSourceBadge";
import { exportFlowCanvasImage } from "../utils/canvasImageExport";
import { resolveRuntimeDisplayName } from "../utils/runtimeDisplay";
import { detectPlaintextSecretsInYaml } from "../utils/remoteSecretSanitize";
import type {
  AgentProfile,
  AssetPluginSummary,
  HostId,
  IndexedUiSlot,
  MarketEntry,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkspaceRecord,
} from "../types";

export interface WorkflowStudioHandle {
  isDirty: () => boolean;
  requestLeave: (onProceed: () => void, kind?: "navigate" | "close") => void;
}

interface Props {
  leadingSlot?: ReactNode;
  marketEntries: MarketEntry[];
  assetPlugins?: AssetPluginSummary[];
  runtimeConfigs: RuntimeView[];
  agents: AgentProfile[];
  sharedSkills?: SharedSkill[];
  sharedMcps?: SharedMcpServer[];
  workspaces?: WorkspaceRecord[];
  activeWorkspaceId?: string | null;
  initialEntryKey?: string | null;
  onInitialEntryConsumed?: () => void;
  initialDraftYaml?: string | null;
  onInitialDraftConsumed?: () => void;
  isVisible?: boolean;
  onPublished: () => Promise<void>;
  onAgentsUpdated?: (next: AgentProfile[]) => void;
  onRunWorkflowYaml?: (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    targetHostId?: HostId
  ) => Promise<void>;
  onDirtyChange?: (dirty: boolean) => void;
}

const NODE_TYPES = {
  studioNode: StudioFlowNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

function edgeToneClass(kind?: string): string {
  switch (kind) {
    case "error":
      return "zf-edge-error";
    case "end":
      return "zf-edge-end";
    case "branch":
      return "zf-edge-branch";
    default:
      return "";
  }
}

function toLayoutInputs(scopeNodes: StudioNodeData[]): LayoutNodeInput[] {
  return scopeNodes.map((n, idx) => {
    const kind = inferNodeKind(n);
    const outputs =
      kind === "end"
        ? []
        : n.outputs && n.outputs.length > 0
        ? n.outputs
        : defaultOutputsForKind(kind);
    return {
      id: n.id,
      order: n.order ?? idx + 1,
      kind,
      outputs,
      dynamic: Boolean(n.dynamic),
    };
  });
}

export const WorkflowStudioView = forwardRef<WorkflowStudioHandle, Props>(
  function WorkflowStudioView(
    {
      leadingSlot,
      marketEntries,
      assetPlugins = [],
      runtimeConfigs,
      agents,
      sharedSkills = [],
      sharedMcps = [],
      workspaces = [],
      activeWorkspaceId = null,
      initialEntryKey,
      onInitialEntryConsumed,
      initialDraftYaml,
      onInitialDraftConsumed,
      isVisible = true,
      onPublished,
      onAgentsUpdated,
      onRunWorkflowYaml,
      onDirtyChange,
    },
    ref
  ) {
    const { t } = useI18n();
    const { resolvedMode } = useTheme();
    const { hosts, statuses, runtimeConfigsByHost } = useHostStore();
    const hasRemoteHosts = hosts.length > 0;
    const initialStarterYaml = useMemo(() => createStarterCanvasYaml(), []);

    const [yamlText, setYamlText] = useState(initialStarterYaml);
    const [baselineYaml, setBaselineYaml] = useState(initialStarterYaml);
    const [baselineLayoutSig, setBaselineLayoutSig] = useState("");
    const [layoutSig, setLayoutSig] = useState("");
    const [activeEntryKey, setActiveEntryKey] = useState<string | null>(null);
    const [isNewDraft, setIsNewDraft] = useState(false);
    // 稳定文档会话键：仅在切换/加载/新建/还原/整份替换工作流时递增，编辑 doc.id 绝不变更
    const [docSessionKey, setDocSessionKey] = useState(0);
    const [publishing, setPublishing] = useState(false);

    const [scopePath, setScopePath] = useState<string[]>([]);
    const [direction, setDirection] = useState<LayoutDirection>("TB");
    const [nodes, setNodes, onNodesChange] = useNodesState<Node<StudioFlowNodeData>>([]);
    const [edges, setEdges, onEdgesChange] = useEdgesState<Edge<StudioFlowEdgeData>>([]);
    const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
    const [selectedNodeIds, setSelectedNodeIds] = useState<string[]>([]);
    const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
    const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
    const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
    const [snapGuides, setSnapGuides] = useState<SnapGuide[]>([]);
    const [gridSnap, setGridSnap] = useState<boolean>(() => {
      try {
        return window.localStorage.getItem("zf.studio.gridSnap") === "1";
      } catch {
        return false;
      }
    });
    const [interactMode, setInteractMode] = useState<"pan" | "select">("pan");
    const [zoomPercent, setZoomPercent] = useState<number>(100);
    const [quickConnect, setQuickConnect] = useState<{
      open: boolean;
      screenX: number;
      screenY: number;
      flowPos: Point;
      sourceId: string;
      sourceHandle: string;
    } | null>(null);
    const [inspectorTab, setInspectorTab] = useState<"props" | "workflow" | "yaml" | "package">(
      "workflow"
    );
    const { open: copilotOpen } = useStudioCopilot();
    const isVisibleRef = useRef(isVisible);
    isVisibleRef.current = isVisible;
    const [exportingImage, setExportingImage] = useState(false);
    const [pluginInspectorSlots, setPluginInspectorSlots] = useState<IndexedUiSlot[]>([]);
    const pluginInspectorReqSeqRef = useRef(0);

    useEffect(() => {
      let cancelled = false;
      const refreshInspectorSlots = () => {
        const seq = ++pluginInspectorReqSeqRef.current;
        void api
          .listPluginUiSlots("node-inspector")
          .then((slots) => {
            if (!cancelled && seq === pluginInspectorReqSeqRef.current) {
              setPluginInspectorSlots(slots);
            }
          })
          .catch(() => {});
      };
      refreshInspectorSlots();
      let unlisten: (() => void) | null = null;
      void subscribeTauriEvent("zeroflow://plugins-changed", () => {
        if (!cancelled) refreshInspectorSlots();
      })
        .then((fn) => {
          if (cancelled) fn();
          else unlisten = fn;
        })
        .catch(() => {});
      return () => {
        cancelled = true;
        pluginInspectorReqSeqRef.current += 1;
        unlisten?.();
      };
    }, []);

    useEffect(() => {
      try {
        window.localStorage.setItem("zf.studio.gridSnap", gridSnap ? "1" : "0");
      } catch {
        // 忽略本地存储异常
      }
    }, [gridSnap]);

    // 属性看板宽度（持久化 + 拖拽调整 + 视口自适应钳制）
    const [inspectorWidth, setInspectorWidth] = useState<number>(() => {
      try {
        const saved = Number(window.localStorage.getItem("zf.studio.inspectorWidth"));
        if (Number.isFinite(saved) && saved >= 300 && saved <= 660) return saved;
      } catch {
        // 忽略本地存储异常
      }
      return 380;
    });
    const [resizingInspector, setResizingInspector] = useState(false);
    const studioRootRef = useRef<HTMLDivElement | null>(null);
    const canvasHostRef = useRef<HTMLDivElement | null>(null);
    const [studioContainerWidth, setStudioContainerWidth] = useState<number>(1280);

    useEffect(() => {
      try {
        window.localStorage.setItem("zf.studio.inspectorWidth", String(Math.round(inspectorWidth)));
      } catch {
        // 忽略本地存储异常
      }
    }, [inspectorWidth]);

    useEffect(() => {
      const el = studioRootRef.current;
      if (!el || typeof ResizeObserver === "undefined") return;
      const obs = new ResizeObserver((entries) => {
        for (const entry of entries) {
          if (entry.contentRect.width > 0) {
            setStudioContainerWidth(entry.contentRect.width);
          }
        }
      });
      obs.observe(el);
      return () => obs.disconnect();
    }, []);

    const effectiveInspectorWidth = useMemo(() => {
      const maxAllowed = Math.max(300, Math.min(660, studioContainerWidth - 360));
      return Math.round(Math.max(300, Math.min(maxAllowed, inspectorWidth)));
    }, [inspectorWidth, studioContainerWidth]);

    const handleInspectorResizeStart = useCallback(
      (e: React.MouseEvent<HTMLDivElement>) => {
        e.preventDefault();
        const startX = e.clientX;
        const startW = effectiveInspectorWidth;
        setResizingInspector(true);
        document.body.style.cursor = "col-resize";
        document.body.style.userSelect = "none";

        const onMove = (ev: MouseEvent) => {
          const maxAllowed = Math.max(300, Math.min(660, studioContainerWidth - 360));
          const next = Math.max(300, Math.min(maxAllowed, startW - (ev.clientX - startX)));
          setInspectorWidth(next);
        };
        const onUp = () => {
          setResizingInspector(false);
          document.body.style.cursor = "";
          document.body.style.userSelect = "";
          window.removeEventListener("mousemove", onMove);
          window.removeEventListener("mouseup", onUp);
        };
        window.addEventListener("mousemove", onMove);
        window.addEventListener("mouseup", onUp);
      },
      [effectiveInspectorWidth, studioContainerWidth]
    );

    // New Workflow Modal state
    const [newCanvasOpen, setNewCanvasOpen] = useState(false);
    const [newWfName, setNewWfName] = useState("新建工作流");
    const [newWfId, setNewWfId] = useState("new-workflow");
    const [newWfVersion, setNewWfVersion] = useState("1.0.0");
    const [newWfPreset, setNewWfPreset] = useState<"blank" | "single">("single");

    // Built-in Rename-on-Publish Modal state
    const [renamePublishOpen, setRenamePublishOpen] = useState(false);
    const [renameWfName, setRenameWfName] = useState("");
    const [renameWfId, setRenameWfId] = useState("");
    const [renameWfVersion, setRenameWfVersion] = useState("1.0.0");
    const [renameTargetHostId, setRenameTargetHostId] = useState<HostId>(LOCAL_HOST_ID);
    const [renameSourceLabel, setRenameSourceLabel] = useState("");
    const renameAfterPublishRef = useRef<(() => void) | null>(null);

    // 多机目标主机发布 Modal 状态
    const [publishTargetModalOpen, setPublishTargetModalOpen] = useState(false);
    const [publishTargetHostId, setPublishTargetHostId] = useState<HostId>(LOCAL_HOST_ID);

    // Unsaved Leave Guard Modal state
    const [pendingLeave, setPendingLeave] = useState<{
      onProceed: () => void;
      kind: "navigate" | "close";
    } | null>(null);

    // 统一画布 Undo/Redo 历史（YAML + 坐标 + 方向 + 边路由）
    const {
      canUndo,
      canRedo,
      record: historyRecord,
      undo: historyUndo,
      redo: historyRedo,
      reset: historyReset,
    } = useCanvasHistory(50);
    const [problemsOpen, setProblemsOpen] = useState(false);
    const [runModalOpen, setRunModalOpen] = useState(false);
    const [runHostId, setRunHostId] = useState<HostId>(LOCAL_HOST_ID);
    const [runRemoteWorkspaces, setRunRemoteWorkspaces] = useState<WorkspaceRecord[]>([]);
    const [runWsLoading, setRunWsLoading] = useState(false);
    const runScopeGenRef = useRef(0);
    const runHostIdRef = useRef<HostId>(runHostId);
    // 记录当前在线周期已尝试拉取运行时列表的远端主机，防空列表触发无限 RPC 循环
    const attemptedRuntimeRefreshRef = useRef<Set<HostId>>(new Set());
    runHostIdRef.current = runHostId;
    const [runWorkspaceId, setRunWorkspaceId] = useState<string>(
      activeWorkspaceId ?? workspaces[0]?.id ?? ""
    );
    const [runInputs, setRunInputs] = useState<Record<string, unknown>>({});
    // 必填项校验未通过时高亮展示的字段 key 列表
    const [runInvalidKeys, setRunInvalidKeys] = useState<string[]>([]);
    const [runCustomFlowId, setRunCustomFlowId] = useState("");
    const [runOrchMode, setRunOrchMode] = useState("");
    const [runningDraft, setRunningDraft] = useState(false);
    const [agentDrawer, setAgentDrawer] = useState<{
      open: boolean;
      mode: "edit" | "create" | "clone";
      agent: AgentProfile | null;
      bindToSelectedNode: boolean;
    }>({ open: false, mode: "edit", agent: null, bindToSelectedNode: true });

    const yamlTextRef = useRef(yamlText);
    yamlTextRef.current = yamlText;

    const directionRef = useRef<LayoutDirection>(direction);
    directionRef.current = direction;

    const scopePathRef = useRef<string[]>(scopePath);
    scopePathRef.current = scopePath;

    const positionsRef = useRef<Record<string, Point>>({});
    const edgeRoutesRef = useRef<Record<string, EdgeRoute>>({});
    const rfInstanceRef = useRef<ReactFlowInstance<
      Node<StudioFlowNodeData>,
      Edge<StudioFlowEdgeData>
    > | null>(null);
    const selectedNodeIdRef = useRef<string | null>(null);
    const selectedNodeIdsRef = useRef<string[]>([]);
    const selectedEdgeIdRef = useRef<string | null>(null);
    const nodesRef = useRef<Node<StudioFlowNodeData>[]>([]);
    const edgesRef = useRef<Edge<StudioFlowEdgeData>[]>([]);
    const autoLoadedInitialRef = useRef(false);
    const isDirtyRef = useRef(false);
    const isReadonlyRef = useRef(false);
    const isDraggingRef = useRef(false);
    const dragStartSnapshotRef = useRef<CanvasHistorySnapshot | null>(null);
    const dragStartPositionsRef = useRef<Record<string, Point>>({});
    const dragMovedRef = useRef(false);
    const dragEdgeIdsRef = useRef<Set<string>>(new Set());
    const dragRoutesClearedRef = useRef(false);
    const layoutReqIdRef = useRef(0);
    const pendingElkRef = useRef<{
      scopePath: string[];
      direction: LayoutDirection;
      markAsBaseline: boolean;
    } | null>(null);
    const connectStartRef = useRef<{ nodeId: string; handleId: string | null } | null>(null);
    const clipboardRef = useRef<{
      nodes: StudioNodeData[];
      edges: StudioEdgeData[];
      positions: Record<string, Point>;
    } | null>(null);
    const insertNodeOnEdgeRef = useRef<((edgeId: string) => void) | null>(null);
    const hoveredNodeIdRef = useRef<string | null>(null);
    const hoveredEdgeIdRef = useRef<string | null>(null);

    selectedNodeIdRef.current = selectedNodeId;
    selectedNodeIdsRef.current = selectedNodeIds;
    selectedEdgeIdRef.current = selectedEdgeId;
    nodesRef.current = nodes;
    edgesRef.current = edges;
    hoveredNodeIdRef.current = hoveredNodeId;
    hoveredEdgeIdRef.current = hoveredEdgeId;

    // 提前解析当前文档与只读状态，确保 isDirty 与后续回调都能准确感知
    const parsedDocMemo = useMemo((): StudioWorkflowDoc | null => {
      try {
        const parsed = yaml.load(yamlText) as StudioWorkflowDoc | null;
        if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
          return null;
        }
        return parsed;
      } catch {
        return null;
      }
    }, [yamlText]);

    const pluginIdSet = useMemo(
      () => new Set(assetPlugins.map((p) => p.plugin_id)),
      [assetPlugins]
    );
    const activeEntryNs = useMemo(
      () => splitNamespacedId(activeEntryKey?.split("@")[0]).namespace,
      [activeEntryKey]
    );
    const activeEntryIdOnly = activeEntryKey?.split("@")[0] ?? null;
    const isCurrentBuiltin = useMemo(
      () =>
        Boolean(
          activeEntryNs ||
            isReadonlyPluginWorkflowId(activeEntryIdOnly, marketEntries, pluginIdSet) ||
            isReadonlyPluginWorkflowId(parsedDocMemo?.id, marketEntries, pluginIdSet)
        ),
      [activeEntryNs, activeEntryIdOnly, parsedDocMemo?.id, marketEntries, pluginIdSet]
    );
    const currentPluginLabel =
      activeEntryNs ??
      (parsedDocMemo?.id ? splitNamespacedId(parsedDocMemo.id).namespace || parsedDocMemo.id : null);
    isReadonlyRef.current = isCurrentBuiltin;

    // 同步当前画布工作流上下文给编排助手，实现会话随画布自动切换且防串线
    useEffect(() => {
      const wfId = parsedDocMemo?.id?.trim() || null;
      const wfName = parsedDocMemo?.name?.trim() || wfId || "";
      setStudioCopilotCurrentWorkflow({
        workflowId: wfId,
        workflowName: wfName,
        entryKey: activeEntryKey,
        isDraft: isNewDraft,
      });
    }, [parsedDocMemo?.id, parsedDocMemo?.name, activeEntryKey, isNewDraft]);

    /** 深拷贝当前画布快照（YAML + 坐标 + 方向 + 边路由）。 */
    const captureSnapshot = useCallback((): CanvasHistorySnapshot => {
      const posCopy: Record<string, Point> = {};
      for (const [k, p] of Object.entries(positionsRef.current)) {
        posCopy[k] = { x: p.x, y: p.y };
      }
      const routeCopy: Record<string, EdgeRoute> = {};
      for (const [k, r] of Object.entries(edgeRoutesRef.current)) {
        routeCopy[k] = {
          points: r.points.map((pt) => ({ x: pt.x, y: pt.y })),
          ...(r.labelPos ? { labelPos: { x: r.labelPos.x, y: r.labelPos.y } } : {}),
        };
      }
      return {
        yaml: yamlTextRef.current,
        positions: posCopy,
        direction: directionRef.current,
        edgeRoutes: routeCopy,
      };
    }, []);

    const commitYamlWithHistory = useCallback(
      (nextYaml: string, mergeWindowMs = 0) => {
        const prev = yamlTextRef.current;
        if (nextYaml === prev) return;
        historyRecord(captureSnapshot(), mergeWindowMs);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
      },
      [captureSnapshot, historyRecord]
    );

    const isDirty = useMemo(() => {
      if (isNewDraft) return true;
      if (isCurrentBuiltin) return false;
      if (yamlText !== baselineYaml) return true;
      if (baselineLayoutSig && layoutSig && layoutSig !== baselineLayoutSig) return true;
      return false;
    }, [isNewDraft, isCurrentBuiltin, yamlText, baselineYaml, baselineLayoutSig, layoutSig]);

    isDirtyRef.current = isDirty;

    useEffect(() => {
      onDirtyChange?.(isDirty);
    }, [isDirty, onDirtyChange]);

    useEffect(() => {
      return () => {
        onDirtyChange?.(false);
      };
    }, [onDirtyChange]);

    // Browser tab close / refresh protection
    useEffect(() => {
      if (!isDirty) return;
      const onBeforeUnload = (e: BeforeUnloadEvent) => {
        e.preventDefault();
        e.returnValue = "";
      };
      window.addEventListener("beforeunload", onBeforeUnload);
      return () => window.removeEventListener("beforeunload", onBeforeUnload);
    }, [isDirty]);

    const scheduleFitView = useCallback((duration = 0) => {
      window.requestAnimationFrame(() => {
        void rfInstanceRef.current?.fitView({ padding: 0.14, maxZoom: 1.05, duration });
      });
    }, []);

    const parseDoc = useCallback(
      (raw?: string): StudioWorkflowDoc | null => {
        if (raw === undefined) return parsedDocMemo;
        try {
          const parsed = yaml.load(raw) as StudioWorkflowDoc | null;
          if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
            return null;
          }
          return parsed;
        } catch {
          return null;
        }
      },
      [parsedDocMemo]
    );

    /** 仅更新右侧属性看板焦点（不强制清空 React Flow 多选集合）。 */
    const focusNodeInspector = useCallback((nodeId: string) => {
      setSelectedNodeId(nodeId);
      setSelectedEdgeId(null);
      setInspectorTab("props");
    }, []);

    /** 程序化选中单个节点（同步更新多选集合与属性面板）。 */
    const selectSingleNode = useCallback(
      (nodeId: string) => {
        selectedNodeIdRef.current = nodeId;
        selectedNodeIdsRef.current = [nodeId];
        setSelectedNodeId(nodeId);
        setSelectedNodeIds([nodeId]);
        setSelectedEdgeId(null);
        setInspectorTab("props");
        setNodes((prev) =>
          prev.map((n) => (n.selected === (n.id === nodeId) ? n : { ...n, selected: n.id === nodeId }))
        );
      },
      [setNodes]
    );

    const selectEdge = useCallback(
      (edgeId: string) => {
        setSelectedEdgeId(edgeId);
        setSelectedNodeId(null);
        setSelectedNodeIds([]);
        setInspectorTab("props");
        setNodes((prev) => (prev.some((n) => n.selected) ? prev.map((n) => ({ ...n, selected: false })) : prev));
      },
      [setNodes]
    );

    const clearSelection = useCallback(() => {
      setSelectedNodeId(null);
      setSelectedNodeIds([]);
      setSelectedEdgeId(null);
      setInspectorTab((prev) => (prev === "props" ? "workflow" : prev));
      setNodes((prev) => (prev.some((n) => n.selected) ? prev.map((n) => ({ ...n, selected: false })) : prev));
    }, [setNodes]);

    const enterSubworkflow = useCallback(
      (nodeId: string) => {
        layoutReqIdRef.current += 1;
        setScopePath((prev) => [...prev, nodeId]);
        setSelectedNodeId(null);
        setSelectedNodeIds([]);
        setSelectedEdgeId(null);
        setHoveredNodeId(null);
        setHoveredEdgeId(null);
        scheduleFitView();
      },
      [scheduleFitView]
    );

    /** 删除指定节点所关联的预计算边路由（拖动/对齐/插入推开后退回实时避障路由）。 */
    const dropEdgeRoutesForNodes = useCallback(
      (nodeIds: Set<string>, scope: string[], scopeEdges?: StudioEdgeData[]) => {
        let edgesToCheck = scopeEdges;
        if (!edgesToCheck) {
          const docNow = parseDoc(yamlTextRef.current);
          const container = docNow ? getScopeContainer(docNow, scope) : null;
          edgesToCheck = container
            ? ensureScopeControlNodes(container.nodes, container.edges).edges
            : [];
        }
        for (const e of edgesToCheck) {
          if (nodeIds.has(e.source) || nodeIds.has(e.target)) {
            delete edgeRoutesRef.current[posKey(scope, e.id)];
            if (scope.length === 0) delete edgeRoutesRef.current[e.id];
          }
        }
      },
      [parseDoc]
    );

    /** 计算边端口近似锚点（用于回边分轨与标签避让）。 */
    const computeApproxEdgeEndpoints = useCallback(
      (
        edge: StudioEdgeData,
        srcNode: StudioNodeData,
        rectMap: Map<string, NodeRect>,
        activeDir: LayoutDirection
      ): { sourcePos: Point; targetPos: Point } | null => {
        const srcRect = rectMap.get(edge.source);
        const tgtRect = rectMap.get(edge.target);
        if (!srcRect || !tgtRect) return null;
        const outputs =
          inferNodeKind(srcNode) === "end"
            ? []
            : srcNode.outputs && srcNode.outputs.length > 0
            ? srcNode.outputs
            : defaultOutputsForKind(inferNodeKind(srcNode));
        const outIdx = Math.max(
          0,
          outputs.findIndex((p) => p.id === (edge.source_output || "next"))
        );
        const ratio = outputs.length > 1 ? (outIdx + 0.5) / outputs.length : 0.5;
        if (activeDir === "LR") {
          return {
            sourcePos: { x: srcRect.x + srcRect.width, y: srcRect.y + srcRect.height * ratio },
            targetPos: { x: tgtRect.x, y: tgtRect.y + tgtRect.height / 2 },
          };
        }
        return {
          sourcePos: { x: srcRect.x + srcRect.width * ratio, y: srcRect.y + srcRect.height },
          targetPos: { x: tgtRect.x + tgtRect.width / 2, y: tgtRect.y },
        };
      },
      []
    );

    const syncGraphFromYaml = useCallback(
      (
        sourceYaml: string,
        activeScope: string[],
        explicitPositions?: Record<string, Point>,
        explicitDirection?: LayoutDirection
      ) => {
        try {
          const doc = yaml.load(sourceYaml) as StudioWorkflowDoc | null;
          if (!doc || !Array.isArray(doc.nodes)) return;
          const container = getScopeContainer(doc, activeScope);
          if (!container) {
            setScopePath([]);
            return;
          }
          const activeDir = explicitDirection ?? directionRef.current;
          const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
            container.nodes,
            container.edges
          );
          const byId = new Map(scopeNodes.map((n) => [n.id, n]));
          const layoutInputs = toLayoutInputs(scopeNodes);
          const layoutInputMap = new Map(layoutInputs.map((li) => [li.id, li]));

          const needsFallback = scopeNodes.some((n) => {
            const pk = posKey(activeScope, n.id);
            return !(
              explicitPositions?.[pk] ??
              explicitPositions?.[n.id] ??
              positionsRef.current[pk]
            );
          });
          const fallbackPos = needsFallback
            ? computeStudioLayout(layoutInputs, scopeEdges)
            : {};

          const prevMeasuredMap = new Map<string, NodeDimensions>();
          for (const existing of nodesRef.current) {
            if (existing.measured?.width && existing.measured?.height) {
              prevMeasuredMap.set(existing.id, {
                width: existing.measured.width,
                height: existing.measured.height,
              });
            }
          }

          const nextNodesData = scopeNodes.map((n, idx) => {
            const pk = posKey(activeScope, n.id);
            const saved =
              explicitPositions?.[pk] ??
              explicitPositions?.[n.id] ??
              positionsRef.current[pk];
            const pos = saved ?? fallbackPos[n.id] ?? { x: 260, y: 40 + idx * 160 };
            positionsRef.current[pk] = pos;

            const kind = inferNodeKind(n);
            const outputs =
              kind === "end"
                ? []
                : n.outputs && n.outputs.length > 0
                ? n.outputs
                : defaultOutputsForKind(kind);

            const agentRef =
              kind === "workflow"
                ? n.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
                : n.agent;
            const resolvedAgent = resolveAgentProfile(agents, agentRef);
            const normAgentId = normalizeAgentId(agentRef);
            const agentLabel = resolvedAgent
              ? resolvedAgent.name
              : normAgentId || undefined;
            const agentRuntime = resolvedAgent?.runtime_id ?? undefined;

            const data: StudioFlowNodeData = {
              nodeId: n.id,
              order: n.order ?? idx + 1,
              title: n.name,
              kind,
              dynamic: Boolean(n.dynamic),
              outputs,
              layoutDirection: activeDir,
              agentLabel,
              agentRuntime,
              subNodeCount: n.workflow?.nodes?.length ?? 0,
              artifactCount: n.artifacts?.length ?? 0,
              hasReviewGate: Boolean(n.review_gate ?? n.human_review),
              reviewRequired: Boolean((n.review_gate ?? n.human_review)?.required),
              hasWhen: Boolean(n.when?.trim()),
              worktreeMode: n.worktree,
              hasFailurePolicy: Boolean(n.on_failure),
              gate: n.gate,
              verifyCount: n.verify?.length ?? 0,
              onSelectNode: focusNodeInspector,
              onEnterSubworkflow: kind === "workflow" ? enterSubworkflow : undefined,
            };

            return { id: n.id, pos, data };
          });

          const obstacles: NodeRect[] = nextNodesData.map(({ id, pos }) => {
            const measured = prevMeasuredMap.get(id);
            const size =
              measured ??
              estimateStudioNodeSize(layoutInputMap.get(id)!, { direction: activeDir });
            return { id, x: pos.x, y: pos.y, width: size.width, height: size.height };
          });
          const rectMap = new Map(obstacles.map((o) => [o.id, o]));

          const validScopeEdges = scopeEdges.filter((e) => byId.has(e.source) && byId.has(e.target));

          // 计算悬停 1 跳焦点高亮集合
          const focusSets = computeFocusSets(
            nextNodesData.map((n) => n.id),
            validScopeEdges,
            isDraggingRef.current
              ? {}
              : { nodeId: hoveredNodeIdRef.current, edgeId: hoveredEdgeIdRef.current }
          );

          // 保留现有 React Flow 节点 measured 字段与拖拽状态，避免 v12 节点卡在 visibility: hidden
          setNodes((prev) => {
            const prevMap = new Map(prev.map((p) => [p.id, p]));
            const selSet = new Set(selectedNodeIdsRef.current);
            return nextNodesData.map(({ id, pos, data }) => {
              const existing = prevMap.get(id);
              const isSelected = selSet.has(id) || id === selectedNodeIdRef.current;
              const dimmed = focusSets.hasFocus && !focusSets.activeNodes.has(id);
              const cls = dimmed ? "is-dimmed" : undefined;
              if (existing) {
                return {
                  ...existing,
                  position: pos,
                  selected: isSelected,
                  className: cls,
                  data,
                };
              }
              return {
                id,
                type: "studioNode",
                position: pos,
                selected: isSelected,
                className: cls,
                data,
              };
            });
          });

          // 回边分轨与自环编号
          const routableEdges = validScopeEdges
            .map((e) => {
              const endpoints = computeApproxEdgeEndpoints(e, byId.get(e.source)!, rectMap, activeDir);
              if (!endpoints) return null;
              return {
                id: e.id,
                source: e.source,
                target: e.target,
                sx: endpoints.sourcePos.x,
                sy: endpoints.sourcePos.y,
                tx: endpoints.targetPos.x,
                ty: endpoints.targetPos.y,
              };
            })
            .filter((item): item is NonNullable<typeof item> => Boolean(item));
          const backEdgeLanes = assignBackEdgeLanes(routableEdges, activeDir);

          const selfLoopCounter = new Map<string, number>();
          const selfLoopIndices: Record<string, number> = {};
          const savedRoutesById: Record<string, EdgeRoute | undefined> = {};
          const labelBoxes: Array<{ id: string; x: number; y: number; text: string }> = [];

          for (const e of validScopeEdges) {
            if (e.source === e.target) {
              const idx = selfLoopCounter.get(e.source) ?? 0;
              selfLoopIndices[e.id] = idx;
              selfLoopCounter.set(e.source, idx + 1);
            }
            const scopedKey = posKey(activeScope, e.id);
            const savedRoute =
              edgeRoutesRef.current[scopedKey] ??
              (activeScope.length === 0 ? edgeRoutesRef.current[e.id] : undefined);
            savedRoutesById[e.id] = savedRoute;

            if (e.label?.trim()) {
              let baseLabelPos = savedRoute?.labelPos;
              if (!baseLabelPos && savedRoute?.points?.length) {
                baseLabelPos = midpointOfPolyline(savedRoute.points);
              }
              if (!baseLabelPos) {
                const endpoints = computeApproxEdgeEndpoints(e, byId.get(e.source)!, rectMap, activeDir);
                if (endpoints) {
                  const fallback = buildFallbackEdgeRoute({
                    edgeId: e.id,
                    source: e.source,
                    target: e.target,
                    sourcePos: endpoints.sourcePos,
                    targetPos: endpoints.targetPos,
                    direction: activeDir,
                    obstacles,
                    laneIndex: backEdgeLanes[e.id] ?? 0,
                    selfLoopIndex: selfLoopIndices[e.id] ?? 0,
                  });
                  baseLabelPos = fallback.labelPos ?? midpointOfPolyline(fallback.points);
                }
              }
              if (baseLabelPos) {
                labelBoxes.push({
                  id: e.id,
                  x: baseLabelPos.x,
                  y: baseLabelPos.y,
                  text: e.label.trim(),
                });
              }
            }
          }

          const resolvedLabelPos = resolveEdgeLabelPositions(labelBoxes, obstacles);

          const rfEdges: Edge<StudioFlowEdgeData>[] = validScopeEdges.map((e) => {
            const srcNode = byId.get(e.source)!;
            const outPort = (
              srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))
            ).find((p) => p.id === (e.source_output || "next"));
            const tone = outPort?.kind ?? (e.source_output === "error" ? "error" : "next");
            const toneClass = edgeToneClass(tone);
            const isSel = e.id === selectedEdgeIdRef.current;
            const isFocused = focusSets.hasFocus && focusSets.activeEdges.has(e.id);
            const isDimmed = focusSets.hasFocus && !focusSets.activeEdges.has(e.id);
            const savedRoute = savedRoutesById[e.id];
            const markerColor = isSel
              ? "var(--zf-accent)"
              : tone === "error"
              ? "var(--zf-err)"
              : tone === "end"
              ? "var(--zf-ok)"
              : tone === "branch"
              ? "var(--zf-warn)"
              : "var(--zf-border-strong)";

            return {
              id: e.id,
              type: "studioEdge",
              source: e.source,
              sourceHandle: e.source_output || "next",
              target: e.target,
              targetHandle: "in",
              selected: isSel,
              className: [
                toneClass,
                isFocused ? "is-focused" : "",
                isDimmed ? "is-dimmed" : "",
              ]
                .filter(Boolean)
                .join(" "),
              data: {
                tone,
                label: e.label?.trim() ? e.label : undefined,
                direction: activeDir,
                routePoints: savedRoute?.points,
                labelPos:
                  e.label?.trim() && savedRoute?.points
                    ? resolvedLabelPos[e.id] ?? savedRoute.labelPos
                    : undefined,
                laneIndex: backEdgeLanes[e.id] ?? 0,
                selfLoopIndex: selfLoopIndices[e.id] ?? 0,
                dimmed: isDimmed,
                focused: isFocused,
                obstacles,
                onSelectEdge: selectEdge,
                onInsertNodeOnEdge: isReadonlyRef.current
                  ? undefined
                  : insertNodeOnEdgeRef.current ?? undefined,
              },
              markerEnd: resolveFlowEdgeMarkerUrl(
                resolveFlowEdgeMarkerToneFromColor(markerColor)
              ),
            };
          });

          setEdges(rfEdges);
        } catch {
          // 用户直接编辑原始 YAML 时忽略临时语法错误
        }
      },
      [
        agents,
        computeApproxEdgeEndpoints,
        enterSubworkflow,
        focusNodeInspector,
        selectEdge,
        setEdges,
        setNodes,
      ]
    );

    /** 应用撤销/重做快照并立即刷新画布。 */
    const applySnapshot = useCallback(
      (snap: CanvasHistorySnapshot) => {
        layoutReqIdRef.current += 1;
        pendingElkRef.current = null;
        const nextPos: Record<string, Point> = {};
        for (const [k, p] of Object.entries(snap.positions)) {
          nextPos[k] = { x: p.x, y: p.y };
        }
        const nextRoutes: Record<string, EdgeRoute> = {};
        for (const [k, r] of Object.entries(snap.edgeRoutes)) {
          nextRoutes[k] = {
            points: r.points.map((pt) => ({ x: pt.x, y: pt.y })),
            ...(r.labelPos ? { labelPos: { x: r.labelPos.x, y: r.labelPos.y } } : {}),
          };
        }
        positionsRef.current = nextPos;
        edgeRoutesRef.current = nextRoutes;
        directionRef.current = snap.direction;
        setDirection(snap.direction);
        yamlTextRef.current = snap.yaml;
        setYamlText(snap.yaml);
        setLayoutSig(serializeLayoutSignature(nextPos, snap.direction));
        syncGraphFromYaml(snap.yaml, scopePathRef.current, nextPos, snap.direction);
      },
      [syncGraphFromYaml]
    );

    const handleUndo = useCallback(() => {
      if (isReadonlyRef.current) return;
      const target = historyUndo(captureSnapshot());
      if (target) applySnapshot(target);
    }, [applySnapshot, captureSnapshot, historyUndo]);

    const handleRedo = useCallback(() => {
      if (isReadonlyRef.current) return;
      const target = historyRedo(captureSnapshot());
      if (target) applySnapshot(target);
    }, [applySnapshot, captureSnapshot, historyRedo]);

    /** 原地更新悬停 1 跳焦点高亮样式，避免重建节点丢失 measured。 */
    useEffect(() => {
      const hasHover = !isDraggingRef.current && (hoveredNodeId !== null || hoveredEdgeId !== null);
      if (!hasHover) {
        setNodes((prev) =>
          prev.some((n) => n.className?.includes("is-dimmed"))
            ? prev.map((n) => (n.className ? { ...n, className: undefined } : n))
            : prev
        );
        setEdges((prev) =>
          prev.some((e) => e.data?.dimmed || e.data?.focused || e.className?.includes("is-dimmed") || e.className?.includes("is-focused"))
            ? prev.map((e) => {
                const toneClass = edgeToneClass(e.data?.tone);
                return {
                  ...e,
                  className: toneClass,
                  data: { ...e.data, dimmed: false, focused: false },
                };
              })
            : prev
        );
        return;
      }

      const focusSets = computeFocusSets(
        nodesRef.current.map((n) => n.id),
        edgesRef.current.map((e) => ({ id: e.id, source: e.source, target: e.target })),
        { nodeId: hoveredNodeId, edgeId: hoveredEdgeId }
      );
      setNodes((prev) =>
        prev.map((n) => {
          const dimmed = focusSets.hasFocus && !focusSets.activeNodes.has(n.id);
          const nextCls = dimmed ? "is-dimmed" : undefined;
          return n.className === nextCls ? n : { ...n, className: nextCls };
        })
      );
      setEdges((prev) =>
        prev.map((e) => {
          const isFocused = focusSets.hasFocus && focusSets.activeEdges.has(e.id);
          const isDimmed = focusSets.hasFocus && !focusSets.activeEdges.has(e.id);
          const toneClass = edgeToneClass(e.data?.tone);
          const nextCls = [
            toneClass,
            isFocused ? "is-focused" : "",
            isDimmed ? "is-dimmed" : "",
          ]
            .filter(Boolean)
            .join(" ");
          if (e.className === nextCls && Boolean(e.data?.dimmed) === isDimmed && Boolean(e.data?.focused) === isFocused) {
            return e;
          }
          return {
            ...e,
            className: nextCls,
            data: { ...e.data, dimmed: isDimmed, focused: isFocused },
          };
        })
      );
    }, [hoveredNodeId, hoveredEdgeId, setNodes, setEdges]);

    /** 基于节点实时位置重算回边分轨与标签防碰撞坐标（用于拖动/对齐/微调结束）。 */
    const refreshLiveEdgeMeta = useCallback(
      (scope: string[], sourceYaml = yamlTextRef.current) => {
        const docNow = parseDoc(sourceYaml);
        const container = docNow ? getScopeContainer(docNow, scope) : null;
        if (!container) return;
        const activeDir = directionRef.current;
        const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );
        const byId = new Map(scopeNodes.map((n) => [n.id, n]));
        const layoutInputs = toLayoutInputs(scopeNodes);
        const layoutInputMap = new Map(layoutInputs.map((li) => [li.id, li]));

        const measuredMap = new Map<string, NodeDimensions>();
        for (const n of nodesRef.current) {
          if (n.measured?.width && n.measured?.height) {
            measuredMap.set(n.id, { width: n.measured.width, height: n.measured.height });
          }
        }
        const obstacles: NodeRect[] = scopeNodes.map((n) => {
          const pos = positionsRef.current[posKey(scope, n.id)] ?? { x: 0, y: 0 };
          const size =
            measuredMap.get(n.id) ??
            estimateStudioNodeSize(layoutInputMap.get(n.id)!, { direction: activeDir });
          return { id: n.id, x: pos.x, y: pos.y, width: size.width, height: size.height };
        });
        const rectMap = new Map(obstacles.map((o) => [o.id, o]));
        const validEdges = scopeEdges.filter((e) => byId.has(e.source) && byId.has(e.target));

        const routableEdges = validEdges
          .map((e) => {
            const ep = computeApproxEdgeEndpoints(e, byId.get(e.source)!, rectMap, activeDir);
            if (!ep) return null;
            return {
              id: e.id,
              source: e.source,
              target: e.target,
              sx: ep.sourcePos.x,
              sy: ep.sourcePos.y,
              tx: ep.targetPos.x,
              ty: ep.targetPos.y,
            };
          })
          .filter((item): item is NonNullable<typeof item> => Boolean(item));
        const backEdgeLanes = assignBackEdgeLanes(routableEdges, activeDir);

        const selfLoopCounter = new Map<string, number>();
        const selfLoopIndices: Record<string, number> = {};
        const labelBoxes: Array<{ id: string; x: number; y: number; text: string }> = [];
        for (const e of validEdges) {
          if (e.source === e.target) {
            const idx = selfLoopCounter.get(e.source) ?? 0;
            selfLoopIndices[e.id] = idx;
            selfLoopCounter.set(e.source, idx + 1);
          }
          const savedRoute =
            edgeRoutesRef.current[posKey(scope, e.id)] ??
            (scope.length === 0 ? edgeRoutesRef.current[e.id] : undefined);
          if (e.label?.trim()) {
            let baseLabelPos = savedRoute?.labelPos;
            if (!baseLabelPos && savedRoute?.points?.length) {
              baseLabelPos = midpointOfPolyline(savedRoute.points);
            }
            if (!baseLabelPos) {
              const ep = computeApproxEdgeEndpoints(e, byId.get(e.source)!, rectMap, activeDir);
              if (ep) {
                const fb = buildFallbackEdgeRoute({
                  edgeId: e.id,
                  source: e.source,
                  target: e.target,
                  sourcePos: ep.sourcePos,
                  targetPos: ep.targetPos,
                  direction: activeDir,
                  obstacles,
                  laneIndex: backEdgeLanes[e.id] ?? 0,
                  selfLoopIndex: selfLoopIndices[e.id] ?? 0,
                });
                baseLabelPos = fb.labelPos ?? midpointOfPolyline(fb.points);
              }
            }
            if (baseLabelPos) {
              labelBoxes.push({
                id: e.id,
                x: baseLabelPos.x,
                y: baseLabelPos.y,
                text: e.label.trim(),
              });
            }
          }
        }
        const resolvedLabelPos = resolveEdgeLabelPositions(labelBoxes, obstacles);

        setEdges((prev) =>
          prev.map((edge) => {
            const savedRoute =
              edgeRoutesRef.current[posKey(scope, edge.id)] ??
              (scope.length === 0 ? edgeRoutesRef.current[edge.id] : undefined);
            return {
              ...edge,
              data: {
                ...edge.data,
                direction: activeDir,
                routePoints: savedRoute?.points,
                labelPos:
                  edge.data?.label && savedRoute?.points
                    ? resolvedLabelPos[edge.id] ?? savedRoute.labelPos
                    : undefined,
                laneIndex: backEdgeLanes[edge.id] ?? 0,
                selfLoopIndex: selfLoopIndices[edge.id] ?? 0,
                obstacles,
              },
            };
          })
        );
      },
      [computeApproxEdgeEndpoints, parseDoc, setEdges]
    );

    /** 执行异步 ELK 分层正交自动布局（支持过期请求号丢弃与真实 measured 尺寸）。 */
    const runElkAutoLayout = useCallback(
      async (
        nextDir?: LayoutDirection,
        options?: {
          targetYaml?: string;
          targetScope?: string[];
          recordUndo?: boolean;
          markAsBaseline?: boolean;
          fitDuration?: number;
        }
      ) => {
        const dir = nextDir ?? directionRef.current;
        const targetYaml = options?.targetYaml ?? yamlTextRef.current;
        const targetScope = options?.targetScope ?? scopePathRef.current;
        const docNow = parseDoc(targetYaml);
        if (!docNow) return;
        const container = getScopeContainer(docNow, targetScope);
        if (!container) return;

        const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );
        const sameScope =
          targetScope.length === scopePathRef.current.length &&
          targetScope.every((seg, i) => seg === scopePathRef.current[i]);

        const measuredSizes: Record<string, NodeDimensions> = {};
        if (sameScope) {
          for (const rfNode of nodesRef.current) {
            if (rfNode.measured?.width && rfNode.measured?.height) {
              measuredSizes[rfNode.id] = {
                width: rfNode.measured.width,
                height: rfNode.measured.height,
              };
            }
          }
        }

        const prevSnap =
          options?.recordUndo && !isReadonlyRef.current ? captureSnapshot() : null;
        const reqId = ++layoutReqIdRef.current;
        try {
          const result = await computeElkLayout(toLayoutInputs(scopeNodes), scopeEdges, {
            direction: dir,
            measuredSizes,
          });
          // 若异步布局期间请求已过期或用户切换了子工作流作用域，丢弃结果以免覆盖当前画布
          const stillSameScope =
            targetScope.length === scopePathRef.current.length &&
            targetScope.every((seg, i) => seg === scopePathRef.current[i]);
          if (reqId !== layoutReqIdRef.current || !stillSameScope) return;

          if (prevSnap) {
            historyRecord(prevSnap);
          }

          const nextPositions: Record<string, Point> = { ...positionsRef.current };
          for (const n of scopeNodes) {
            if (result.positions[n.id]) {
              nextPositions[posKey(targetScope, n.id)] = result.positions[n.id];
            }
          }

          // 更新当前作用域的边路由（保留其他作用域路由，避免跨层 ID 冲突）
          const nextRoutes: Record<string, EdgeRoute> = { ...edgeRoutesRef.current };
          for (const e of scopeEdges) {
            const sk = posKey(targetScope, e.id);
            delete nextRoutes[sk];
            if (targetScope.length === 0) delete nextRoutes[e.id];
          }
          for (const [eid, route] of Object.entries(result.edgeRoutes)) {
            nextRoutes[posKey(targetScope, eid)] = route;
          }

          positionsRef.current = nextPositions;
          edgeRoutesRef.current = nextRoutes;
          directionRef.current = dir;
          setDirection(dir);
          const nextSig = serializeLayoutSignature(nextPositions, dir);
          setLayoutSig(nextSig);
          if (options?.markAsBaseline) {
            setBaselineLayoutSig(nextSig);
          }
          syncGraphFromYaml(targetYaml, targetScope, nextPositions, dir);
          scheduleFitView(options?.fitDuration ?? 220);
        } catch (err) {
          const stillSameScope =
            targetScope.length === scopePathRef.current.length &&
            targetScope.every((seg, i) => seg === scopePathRef.current[i]);
          if (reqId === layoutReqIdRef.current && stillSameScope) {
            toast.err(`自动布局失败：${err instanceof Error ? err.message : String(err)}`);
          }
        }
      },
      [captureSnapshot, historyRecord, parseDoc, scheduleFitView, syncGraphFromYaml]
    );

    useEffect(() => {
      syncGraphFromYaml(yamlText, scopePath);
    }, [yamlText, scopePath, syncGraphFromYaml]);

    // 首次无布局载入或 Copilot 替换后，拿到真实节点 measured 尺寸立即触发一次 ELK 自动布局
    useEffect(() => {
      const pending = pendingElkRef.current;
      if (!pending || nodes.length === 0) return;
      const allMeasured = nodes.every(
        (n) => (n.measured?.width ?? 0) > 0 && (n.measured?.height ?? 0) > 0
      );
      if (!allMeasured) return;
      pendingElkRef.current = null;
      void runElkAutoLayout(pending.direction, {
        targetYaml: yamlTextRef.current,
        targetScope: pending.scopePath,
        recordUndo: false,
        markAsBaseline: pending.markAsBaseline,
        fitDuration: 220,
      });
    }, [nodes, runElkAutoLayout]);

    useEffect(() => {
      setEdges((prev) =>
        prev.map((e) => {
          const isSel = e.id === selectedEdgeId;
          if (e.selected === isSel) return e;
          const tone = e.data?.tone;
          const markerColor = isSel
            ? "var(--zf-accent)"
            : tone === "error"
            ? "var(--zf-err)"
            : tone === "end"
            ? "var(--zf-ok)"
            : tone === "branch"
            ? "var(--zf-warn)"
            : "var(--zf-border-strong)";
          return {
            ...e,
            selected: isSel,
            markerEnd: resolveFlowEdgeMarkerUrl(
              resolveFlowEdgeMarkerToneFromColor(markerColor)
            ),
          };
        })
      );
    }, [selectedEdgeId, setEdges]);

    const doLoadEntry = useCallback(
      async (entryVal: string, silent = false) => {
        if (!entryVal) return;
        const [id, version] = entryVal.split("@");
        try {
          layoutReqIdRef.current += 1;
          pendingElkRef.current = null;
          const [loadedYaml, layoutJson] = await Promise.all([
            api.marketGetYaml(id, version),
            api.marketGetLayout(id, version).catch(() => null),
          ]);
          const parsedLayout = parseLayoutJson(layoutJson);
          const hasSavedPositions = Object.keys(parsedLayout.positions).length > 0;
          positionsRef.current = { ...parsedLayout.positions };
          edgeRoutesRef.current = { ...parsedLayout.edgeRoutes };
          directionRef.current = parsedLayout.direction;
          setDirection(parsedLayout.direction);

          const sig = hasSavedPositions
            ? serializeLayoutSignature(positionsRef.current, parsedLayout.direction)
            : "";
          setActiveEntryKey(entryVal);
          setIsNewDraft(false);
          setDocSessionKey((n) => n + 1);
          setScopePath([]);
          setSelectedNodeId(null);
          setSelectedNodeIds([]);
          setSelectedEdgeId(null);
          setHoveredNodeId(null);
          setHoveredEdgeId(null);
          setSnapGuides([]);
          setInspectorTab("workflow");
          yamlTextRef.current = loadedYaml;
          setYamlText(loadedYaml);
          setBaselineYaml(loadedYaml);
          historyReset();
          setBaselineLayoutSig(sig);
          setLayoutSig(sig);
          syncGraphFromYaml(loadedYaml, [], parsedLayout.positions, parsedLayout.direction);
          if (!hasSavedPositions) {
            // 无保存坐标时先同步瞬时落位，拿到 measured 尺寸后自动升级为 ELK 正交布局
            pendingElkRef.current = {
              scopePath: [],
              direction: parsedLayout.direction,
              markAsBaseline: true,
            };
          }
          if (!silent) {
            toast.ok(`已载入 ${id}@${version}`);
          }
          scheduleFitView(0);
        } catch (e) {
          toast.err(`载入失败：${String(e)}`);
        }
      },
      [historyReset, scheduleFitView, syncGraphFromYaml]
    );

    // Support opening a specific workflow directly from Market
    useEffect(() => {
      if (!initialEntryKey) return;
      autoLoadedInitialRef.current = true;
      void doLoadEntry(initialEntryKey, true);
      onInitialEntryConsumed?.();
    }, [initialEntryKey, doLoadEntry, onInitialEntryConsumed]);

    // Support opening an exported Run-to-Playbook YAML draft directly in Studio
    useEffect(() => {
      if (!initialDraftYaml) return;
      autoLoadedInitialRef.current = true;
      layoutReqIdRef.current += 1;
      positionsRef.current = {};
      edgeRoutesRef.current = {};
      directionRef.current = "TB";
      setDirection("TB");
      setScopePath([]);
      setSelectedNodeId(null);
      setSelectedNodeIds([]);
      setSelectedEdgeId(null);
      setHoveredNodeId(null);
      setHoveredEdgeId(null);
      setSnapGuides([]);
      setInspectorTab("workflow");
      setActiveEntryKey(null);
      setIsNewDraft(true);
      setDocSessionKey((n) => n + 1);
      setBaselineLayoutSig("");
      setLayoutSig("");
      yamlTextRef.current = initialDraftYaml;
      setYamlText(initialDraftYaml);
      setBaselineYaml("");
      historyReset();
      syncGraphFromYaml(initialDraftYaml, [], {}, "TB");
      pendingElkRef.current = {
        scopePath: [],
        direction: "TB",
        markAsBaseline: false,
      };
      scheduleFitView(120);
      onInitialDraftConsumed?.();
    }, [historyReset, initialDraftYaml, onInitialDraftConsumed, scheduleFitView, syncGraphFromYaml]);

    // On initial mount, load the first user-published workflow, or fall back to the first built-in workflow
    useEffect(() => {
      if (autoLoadedInitialRef.current || initialEntryKey) return;
      if (marketEntries.length === 0) return;
      autoLoadedInitialRef.current = true;
      const userEntries = marketEntries.filter((m) => !isBuiltinWorkflowEntry(m));
      const first = userEntries[0] ?? marketEntries[0];
      if (first) {
        void doLoadEntry(`${first.id}@${first.version}`, true);
      }
    }, [marketEntries, initialEntryKey, doLoadEntry]);

    const requestLeave = useCallback(
      (onProceed: () => void, kind: "navigate" | "close" = "navigate") => {
        if (!isDirtyRef.current) {
          onProceed();
          return;
        }
        setPendingLeave({ onProceed, kind });
      },
      []
    );

    useImperativeHandle(
      ref,
      () => ({
        isDirty: () => isDirtyRef.current,
        requestLeave,
      }),
      [requestLeave]
    );

    const updateDoc = useCallback(
      (mutator: (doc: StudioWorkflowDoc) => void) => {
        if (isReadonlyRef.current) return;
        const doc = parseDoc();
        if (!doc) return;
        mutator(doc);
        const { doc: sanitized } = sanitizeWorkflowDoc(doc);
        const nextYaml = dumpWorkflowYaml(sanitized);
        commitYamlWithHistory(nextYaml);
      },
      [parseDoc, commitYamlWithHistory]
    );

    const updateScope = useCallback(
      (
        mutator: (
          nodes: StudioNodeData[],
          edges: StudioEdgeData[]
        ) => { nodes: StudioNodeData[]; edges: StudioEdgeData[] }
      ) => {
        updateDoc((doc) => {
          applyScopeGraph(doc, scopePath, mutator);
        });
      },
      [updateDoc, scopePath]
    );

    const updateScopeWithoutHistory = useCallback(
      (
        mutator: (
          nodes: StudioNodeData[],
          edges: StudioEdgeData[]
        ) => { nodes: StudioNodeData[]; edges: StudioEdgeData[] }
      ) => {
        if (isReadonlyRef.current) return;
        const docNow = parseDoc(yamlTextRef.current);
        if (!docNow) return;
        applyScopeGraph(docNow, scopePathRef.current, mutator);
        const { doc: sanitized } = sanitizeWorkflowDoc(docNow);
        const nextYaml = dumpWorkflowYaml(sanitized);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
      },
      [parseDoc]
    );

    const deleteNode = useCallback(
      (nodeId: string) => {
        if (isReadonlyRef.current) return;
        const docNow = parseDoc(yamlTextRef.current);
        const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
        const target = container?.nodes.find((n) => n.id === nodeId);
        if (!target) return;
        const kind = inferNodeKind(target);
        if (kind === "start" || kind === "end") return;

        const snap = captureSnapshot();
        dropEdgeRoutesForNodes(new Set([nodeId]), scopePathRef.current);
        delete positionsRef.current[posKey(scopePathRef.current, nodeId)];

        updateScopeWithoutHistory((sn, se) => ({
          nodes: sn
            .filter((n) => n.id !== nodeId)
            .map((n) => ({
              ...n,
              depends_on: n.depends_on?.filter((d) => d !== nodeId),
              on_failure:
                n.on_failure?.rework_to === nodeId
                  ? { ...n.on_failure, rework_to: undefined }
                  : n.on_failure,
            })),
          edges: se.filter((e) => e.source !== nodeId && e.target !== nodeId),
        }));
        historyRecord(snap);
        setSelectedNodeId((prev) => (prev === nodeId ? null : prev));
        setSelectedNodeIds((prev) => prev.filter((id) => id !== nodeId));
        setInspectorTab("workflow");
      },
      [captureSnapshot, dropEdgeRoutesForNodes, historyRecord, parseDoc, updateScopeWithoutHistory]
    );

    const renameNode = useCallback(
      (oldId: string, newId: string) => {
        if (isReadonlyRef.current) return;
        const cleanNew = newId.trim();
        if (!cleanNew || cleanNew === oldId || !isValidSlug(cleanNew)) return;

        const scope = scopePathRef.current;
        const docNow = parseDoc(yamlTextRef.current);
        if (!docNow) return;
        const container = getScopeContainer(docNow, scope);
        if (!container) return;
        const { nodes: currentScopeNodes, edges: currentScopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );
        if (!currentScopeNodes.some((n) => n.id === oldId)) return;
        if (currentScopeNodes.some((n) => n.id === cleanNew)) return;

        const snap = captureSnapshot();
        const oldPk = posKey(scope, oldId);
        const newPk = posKey(scope, cleanNew);
        if (positionsRef.current[oldPk]) {
          positionsRef.current[newPk] = positionsRef.current[oldPk];
          delete positionsRef.current[oldPk];
        }
        dropEdgeRoutesForNodes(new Set([oldId]), scope, currentScopeEdges);

        applyScopeGraph(docNow, scope, (sn, se) => {
          const nextNodes = sn.map((n) => ({
            ...n,
            id: n.id === oldId ? cleanNew : n.id,
            depends_on: n.depends_on?.map((d) => (d === oldId ? cleanNew : d)),
            on_failure:
              n.on_failure?.rework_to === oldId
                ? { ...n.on_failure, rework_to: cleanNew }
                : n.on_failure,
          }));
          const nextEdges = se.map((e) => ({
            ...e,
            source: e.source === oldId ? cleanNew : e.source,
            target: e.target === oldId ? cleanNew : e.target,
          }));
          return { nodes: nextNodes, edges: nextEdges };
        });
        rewritePlanSourceRefsRecursive(docNow.nodes, oldId, cleanNew);
        const { doc: sanitized } = sanitizeWorkflowDoc(docNow);
        const nextYaml = dumpWorkflowYaml(sanitized);
        historyRecord(snap);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
        setSelectedNodeId((prev) => (prev === oldId ? cleanNew : prev));
        setSelectedNodeIds((prev) => prev.map((id) => (id === oldId ? cleanNew : id)));
      },
      [captureSnapshot, dropEdgeRoutesForNodes, historyRecord, parseDoc]
    );

    const handleNodesChange = useCallback(
      (changes: NodeChange<Node<StudioFlowNodeData>>[]) => {
        const removedIds: string[] = [];
        let hasSelectChange = false;
        const selectSet = new Set(selectedNodeIdsRef.current);
        let newlySelectedId: string | null = null;

        for (const ch of changes) {
          if (ch.type === "position" && ch.position) {
            positionsRef.current[posKey(scopePath, ch.id)] = {
              x: ch.position.x,
              y: ch.position.y,
            };
          } else if (ch.type === "select") {
            hasSelectChange = true;
            if (ch.selected) {
              selectSet.add(ch.id);
              newlySelectedId = ch.id;
            } else {
              selectSet.delete(ch.id);
            }
          } else if (ch.type === "remove") {
            removedIds.push(ch.id);
          }
        }

        if (hasSelectChange) {
          const nextIds = Array.from(selectSet);
          selectedNodeIdsRef.current = nextIds;
          setSelectedNodeIds(nextIds);
          if (nextIds.length === 1) {
            setSelectedNodeId(nextIds[0]);
            setSelectedEdgeId(null);
            setInspectorTab("props");
          } else if (newlySelectedId) {
            setSelectedNodeId(newlySelectedId);
            setSelectedEdgeId(null);
            setInspectorTab("props");
          } else if (nextIds.length === 0) {
            setSelectedNodeId(null);
          }
        }

        const currentNodes = nodesRef.current;
        const safeChanges = changes.filter((ch) => {
          if (ch.type !== "remove") return true;
          if (isReadonlyRef.current) return false;
          const target = currentNodes.find((n) => n.id === ch.id);
          return target && target.data.kind !== "start" && target.data.kind !== "end";
        });

        if (!isReadonlyRef.current) {
          for (const rid of removedIds) {
            const target = currentNodes.find((n) => n.id === rid);
            if (target && target.data.kind !== "start" && target.data.kind !== "end") {
              deleteNode(rid);
            }
          }
        }

        onNodesChange(safeChanges);
      },
      [deleteNode, onNodesChange, scopePath]
    );

    const handleEdgesChange = useCallback(
      (changes: EdgeChange<Edge<StudioFlowEdgeData>>[]) => {
        let newlySelectedEdge: string | null = null;
        const removedIds: string[] = [];

        for (const ch of changes) {
          if (ch.type === "select" && ch.selected) {
            newlySelectedEdge = ch.id;
          } else if (ch.type === "remove") {
            removedIds.push(ch.id);
          }
        }

        if (newlySelectedEdge) {
          selectEdge(newlySelectedEdge);
        }

        if (removedIds.length > 0 && !isReadonlyRef.current) {
          const snap = captureSnapshot();
          if (selectedEdgeId && removedIds.includes(selectedEdgeId)) {
            setSelectedEdgeId(null);
          }
          const scope = scopePathRef.current;
          for (const eid of removedIds) {
            delete edgeRoutesRef.current[posKey(scope, eid)];
            if (scope.length === 0) delete edgeRoutesRef.current[eid];
          }
          const prevYaml = yamlTextRef.current;
          updateScopeWithoutHistory((sn, se) => ({
            nodes: sn,
            edges: se.filter((e) => !removedIds.includes(e.id)),
          }));
          if (yamlTextRef.current !== prevYaml) {
            historyRecord(snap);
          }
        }
        onEdgesChange(isReadonlyRef.current ? changes.filter((ch) => ch.type !== "remove") : changes);
      },
      [captureSnapshot, historyRecord, onEdgesChange, selectEdge, selectedEdgeId, updateScopeWithoutHistory]
    );

    const autoTopologicalLayout = useCallback(() => {
      void runElkAutoLayout(directionRef.current, { recordUndo: true, fitDuration: 240 });
    }, [runElkAutoLayout]);

    const handleChangeDirection = useCallback(
      (nextDir: LayoutDirection) => {
        if (nextDir === directionRef.current) return;
        if (isReadonlyRef.current) {
          // 只读工作流仅切换本地视图方向并重算 ELK，不记录撤销历史也不标脏
          directionRef.current = nextDir;
          setDirection(nextDir);
          void runElkAutoLayout(nextDir, { recordUndo: false, fitDuration: 240 });
          return;
        }
        void runElkAutoLayout(nextDir, { recordUndo: true, fitDuration: 240 });
      },
      [runElkAutoLayout]
    );

    /** 获取当前作用域节点的实时包围矩形（优先使用 React Flow measured）。 */
    const getNodeRectsForIds = useCallback(
      (ids: string[]): NodeRect[] => {
        const docNow = parseDoc(yamlTextRef.current);
        const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
        if (!container) return [];
        const { nodes: scopeNodes } = ensureScopeControlNodes(container.nodes, container.edges);
        const layoutInputs = new Map(toLayoutInputs(scopeNodes).map((li) => [li.id, li]));
        const nodeMap = new Map(nodesRef.current.map((n) => [n.id, n]));
        const rects: NodeRect[] = [];
        for (const id of ids) {
          const li = layoutInputs.get(id);
          if (!li) continue;
          const rfNode = nodeMap.get(id);
          const pos = positionsRef.current[posKey(scopePathRef.current, id)] ?? rfNode?.position;
          if (!pos) continue;
          const size =
            rfNode?.measured?.width && rfNode?.measured?.height
              ? { width: rfNode.measured.width, height: rfNode.measured.height }
              : estimateStudioNodeSize(li, { direction: directionRef.current });
          rects.push({ id, x: pos.x, y: pos.y, width: size.width, height: size.height });
        }
        return rects;
      },
      [parseDoc]
    );

    /** 应用一批节点坐标变更（清空受影响边路由、更新节点位置并刷新实时边元数据）。 */
    const applyBatchPositions = useCallback(
      (updates: Record<string, Point>, recordUndoBefore = true, mergeWindowMs = 0) => {
        const ids = Object.keys(updates);
        if (ids.length === 0 || isReadonlyRef.current) return;
        if (recordUndoBefore) {
          historyRecord(captureSnapshot(), mergeWindowMs);
        }
        const scope = scopePathRef.current;
        for (const [id, pt] of Object.entries(updates)) {
          positionsRef.current[posKey(scope, id)] = { x: Math.round(pt.x), y: Math.round(pt.y) };
        }
        dropEdgeRoutesForNodes(new Set(ids), scope);
        setNodes((prev) =>
          prev.map((n) => {
            const next = updates[n.id];
            if (!next) return n;
            return { ...n, position: { x: Math.round(next.x), y: Math.round(next.y) } };
          })
        );
        refreshLiveEdgeMeta(scope);
        setLayoutSig(serializeLayoutSignature(positionsRef.current, directionRef.current));
      },
      [captureSnapshot, dropEdgeRoutesForNodes, historyRecord, refreshLiveEdgeMeta, setNodes]
    );

    const handleAlign = useCallback(
      (mode: AlignMode) => {
        const rects = getNodeRectsForIds(selectedNodeIdsRef.current);
        if (rects.length < 2) return;
        const nextPos = alignNodeRects(rects, mode);
        applyBatchPositions(nextPos, true);
      },
      [applyBatchPositions, getNodeRectsForIds]
    );

    const handleDistribute = useCallback(
      (axis: DistributeAxis) => {
        const rects = getNodeRectsForIds(selectedNodeIdsRef.current);
        if (rects.length < 3) return;
        const nextPos = distributeNodeRects(rects, axis);
        applyBatchPositions(nextPos, true);
      },
      [applyBatchPositions, getNodeRectsForIds]
    );

    const pasteSelectionData = useCallback(
      (source: {
        nodes: StudioNodeData[];
        edges: StudioEdgeData[];
        positions: Record<string, Point>;
      }) => {
        if (isReadonlyRef.current || source.nodes.length === 0) return;
        const docNow = parseDoc(yamlTextRef.current);
        const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
        if (!container) return;
        const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );

        const result = cloneNodeSelection({
          selectedIds: source.nodes.map((n) => n.id),
          nodes: [...source.nodes],
          edges: [...source.edges],
          positions: source.positions,
          offset: { x: 32, y: 32 },
          existingNodeIds: scopeNodes.map((n) => n.id),
          existingEdgeIds: scopeEdges.map((e) => e.id),
        });
        if (result.nodes.length === 0) return;

        // 同步重映射克隆子图内部的失败返工目标引用
        for (const cloned of result.nodes) {
          if (cloned.on_failure?.rework_to && result.idMap[cloned.on_failure.rework_to]) {
            cloned.on_failure = {
              ...cloned.on_failure,
              rework_to: result.idMap[cloned.on_failure.rework_to],
            };
          }
        }

        const snap = captureSnapshot();
        const scope = scopePathRef.current;
        for (const [id, pt] of Object.entries(result.positions)) {
          positionsRef.current[posKey(scope, id)] = pt;
        }

        applyScopeGraph(docNow!, scope, (sn, se) => {
          const endIdx = sn.findIndex((n) => inferNodeKind(n) === "end");
          const nextNodes = [...sn];
          if (endIdx >= 0) {
            nextNodes.splice(endIdx, 0, ...result.nodes);
          } else {
            nextNodes.push(...result.nodes);
          }
          return { nodes: nextNodes, edges: [...se, ...result.edges] };
        });
        const { doc: sanitized } = sanitizeWorkflowDoc(docNow!);
        const nextYaml = dumpWorkflowYaml(sanitized);
        historyRecord(snap);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
        const newIds = result.nodes.map((n) => n.id);
        selectedNodeIdRef.current = newIds[0] ?? null;
        selectedNodeIdsRef.current = newIds;
        setSelectedNodeIds(newIds);
        setSelectedNodeId(newIds[0] ?? null);
        setSelectedEdgeId(null);
        setInspectorTab("props");
        setLayoutSig(serializeLayoutSignature(positionsRef.current, directionRef.current));
        toast.ok(`已复制生成 ${result.nodes.length} 个节点`);
      },
      [captureSnapshot, historyRecord, parseDoc]
    );

    const handleCopyNodes = useCallback(() => {
      if (isReadonlyRef.current) return false;
      const selIds = selectedNodeIdsRef.current;
      if (selIds.length === 0) return false;
      const docNow = parseDoc(yamlTextRef.current);
      const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
      if (!container) return false;
      const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
        container.nodes,
        container.edges
      );
      const selSet = new Set(selIds);
      const pickedNodes = scopeNodes.filter((n) => {
        if (!selSet.has(n.id)) return false;
        const kind = inferNodeKind(n);
        return kind !== "start" && kind !== "end";
      });
      if (pickedNodes.length === 0) return false;
      const pickedIdSet = new Set(pickedNodes.map((n) => n.id));
      const pickedEdges = scopeEdges.filter(
        (e) => pickedIdSet.has(e.source) && pickedIdSet.has(e.target)
      );
      const pickedPositions: Record<string, Point> = {};
      for (const n of pickedNodes) {
        const p = positionsRef.current[posKey(scopePathRef.current, n.id)];
        if (p) pickedPositions[n.id] = { x: p.x, y: p.y };
      }
      clipboardRef.current = {
        nodes: pickedNodes.map((n) => structuredClone(n)),
        edges: pickedEdges.map((e) => structuredClone(e)),
        positions: pickedPositions,
      };
      toast.info(`已复制 ${pickedNodes.length} 个节点`);
      return true;
    }, [parseDoc]);

    const handlePasteNodes = useCallback(() => {
      if (isReadonlyRef.current || !clipboardRef.current) return false;
      const clip = clipboardRef.current;
      pasteSelectionData(clip);
      // 递增粘贴偏移，便于连续粘贴层叠展开
      const nextPos: Record<string, Point> = {};
      for (const [k, p] of Object.entries(clip.positions)) {
        nextPos[k] = { x: p.x + 32, y: p.y + 32 };
      }
      clipboardRef.current = { ...clip, positions: nextPos };
      return true;
    }, [pasteSelectionData]);

    const handleDuplicateNodes = useCallback(() => {
      if (isReadonlyRef.current) return false;
      const selIds = selectedNodeIdsRef.current;
      if (selIds.length === 0) return false;
      const docNow = parseDoc(yamlTextRef.current);
      const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
      if (!container) return false;
      const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
        container.nodes,
        container.edges
      );
      const selSet = new Set(selIds);
      const pickedNodes = scopeNodes.filter((n) => {
        if (!selSet.has(n.id)) return false;
        const kind = inferNodeKind(n);
        return kind !== "start" && kind !== "end";
      });
      if (pickedNodes.length === 0) return false;
      const pickedIdSet = new Set(pickedNodes.map((n) => n.id));
      const pickedEdges = scopeEdges.filter(
        (e) => pickedIdSet.has(e.source) && pickedIdSet.has(e.target)
      );
      const pickedPositions: Record<string, Point> = {};
      for (const n of pickedNodes) {
        const p = positionsRef.current[posKey(scopePathRef.current, n.id)];
        if (p) pickedPositions[n.id] = { x: p.x, y: p.y };
      }
      pasteSelectionData({
        nodes: pickedNodes,
        edges: pickedEdges,
        positions: pickedPositions,
      });
      return true;
    }, [parseDoc, pasteSelectionData]);

    const openNewCanvasModalImmediate = () => {
      const existingIds = new Set(marketEntries.map((m) => m.id));
      const currentId = parseDoc()?.id;
      if (currentId) existingIds.add(currentId);
      let candidate = "new-workflow";
      let n = 1;
      while (existingIds.has(candidate)) {
        n += 1;
        candidate = `new-workflow-${n}`;
      }
      setNewWfName(n === 1 ? "新建工作流" : `新建工作流 ${n}`);
      setNewWfId(candidate);
      setNewWfVersion("1.0.0");
      setNewWfPreset("single");
      setNewCanvasOpen(true);
    };

    const handleRequestNewCanvas = () => {
      requestLeave(() => {
        openNewCanvasModalImmediate();
      }, "navigate");
    };

    const handleCreateNewCanvas = () => {
      const cleanId = newWfId.trim();
      const cleanName = newWfName.trim() || "新建工作流";
      const cleanVer = newWfVersion.trim() || "1.0.0";
      if (!isValidSlug(cleanId) || isBuiltinWorkflowId(cleanId, marketEntries)) return;

      const freshYaml = buildNewWorkflowYaml({
        id: cleanId,
        name: cleanName,
        version: cleanVer,
        preset: newWfPreset,
      });
      layoutReqIdRef.current += 1;
      positionsRef.current = {};
      edgeRoutesRef.current = {};
      directionRef.current = "TB";
      setDirection("TB");
      setScopePath([]);
      setSelectedNodeId(null);
      setSelectedNodeIds([]);
      setSelectedEdgeId(null);
      setHoveredNodeId(null);
      setHoveredEdgeId(null);
      setSnapGuides([]);
      setInspectorTab("workflow");
      setActiveEntryKey(null);
      setIsNewDraft(true);
      setDocSessionKey((n) => n + 1);
      setBaselineLayoutSig("");
      setLayoutSig("");
      yamlTextRef.current = freshYaml;
      setYamlText(freshYaml);
      setBaselineYaml("");
      historyReset();
      pendingElkRef.current = {
        scopePath: [],
        direction: "TB",
        markAsBaseline: false,
      };
      setNewCanvasOpen(false);
      toast.ok(`已新建「${cleanName}」，请编排完成后点击「发布」`);
      scheduleFitView(0);
    };

    const handleSelectWorkflowFromSwitcher = (entryKey: string) => {
      requestLeave(() => {
        void doLoadEntry(entryKey);
      }, "navigate");
    };

    const handleRevertChanges = () => {
      if (activeEntryKey) {
        void doLoadEntry(activeEntryKey, true).then(() => {
          toast.info("已还原至上次发布版本");
        });
      } else if (baselineYaml) {
        layoutReqIdRef.current += 1;
        positionsRef.current = {};
        edgeRoutesRef.current = {};
        directionRef.current = "TB";
        setDirection("TB");
        setDocSessionKey((n) => n + 1);
        setScopePath([]);
        setSelectedNodeId(null);
        setSelectedNodeIds([]);
        setSelectedEdgeId(null);
        setHoveredNodeId(null);
        setHoveredEdgeId(null);
        setSnapGuides([]);
        yamlTextRef.current = baselineYaml;
        setYamlText(baselineYaml);
        setLayoutSig(baselineLayoutSig);
        historyReset();
        toast.info("已还原修改");
      }
    };

    const deleteEdge = useCallback(
      (edgeId: string) => {
        if (isReadonlyRef.current) return;
        const snap = captureSnapshot();
        const scope = scopePathRef.current;
        delete edgeRoutesRef.current[posKey(scope, edgeId)];
        if (scope.length === 0) delete edgeRoutesRef.current[edgeId];
        const prevYaml = yamlTextRef.current;
        updateScopeWithoutHistory((sn, se) => ({
          nodes: sn,
          edges: se.filter((e) => e.id !== edgeId),
        }));
        if (yamlTextRef.current !== prevYaml) {
          historyRecord(snap);
        }
        setSelectedEdgeId(null);
        setInspectorTab("workflow");
      },
      [captureSnapshot, historyRecord, updateScopeWithoutHistory]
    );

    const mutateSelectedEdge = (fn: (edge: StudioEdgeData) => void) => {
      if (!selectedEdgeId) return;
      updateScope((sn, se) => ({
        nodes: sn,
        edges: se.map((e) => {
          if (e.id !== selectedEdgeId) return e;
          const copy: StudioEdgeData = { ...e };
          fn(copy);
          return copy;
        }),
      }));
    };

    const validateEdgeConnection = useCallback(
      (
        source: string,
        target: string,
        sourceOutput: string,
        ignoreEdgeId?: string,
        allowSelfLoop = false
      ): boolean => {
        if (!allowSelfLoop && source === target) return false;
        const docNow = parseDoc(yamlTextRef.current);
        if (!docNow) return false;
        const container = getScopeContainer(docNow, scopePathRef.current);
        if (!container) return false;
        const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
          container.nodes,
          container.edges
        );
        const srcNode = scopeNodes.find((n) => n.id === source);
        const tgtNode = scopeNodes.find((n) => n.id === target);
        if (!srcNode || !tgtNode) return false;
        if (inferNodeKind(srcNode) === "end" || inferNodeKind(tgtNode) === "start") {
          toast.warn("不能从结束节点连出，或连向开始节点");
          return false;
        }
        const dup = scopeEdges.some(
          (e) =>
            e.id !== ignoreEdgeId &&
            e.source === source &&
            (e.source_output || "next") === sourceOutput &&
            e.target === target
        );
        if (dup) return false;
        return true;
      },
      [parseDoc]
    );

    const onConnect = (conn: Connection) => {
      if (isReadonlyRef.current) return;
      if (!conn.source || !conn.target) return;
      const sourceOutput = conn.sourceHandle || "next";
      if (!validateEdgeConnection(conn.source, conn.target, sourceOutput, undefined, false)) {
        return;
      }
      updateScope((sn, se) => {
        const nextEdge: StudioEdgeData = {
          id: `e-${conn.source}-${sourceOutput}-${conn.target}-${Date.now()
            .toString(36)
            .slice(-4)}`,
          source: conn.source!,
          source_output: sourceOutput,
          target: conn.target!,
        };
        return { nodes: sn, edges: [...se, nextEdge] };
      });
    };

    const handleReconnect = useCallback(
      (oldEdge: Edge<StudioFlowEdgeData>, newConn: Connection) => {
        if (isReadonlyRef.current) return;
        if (!newConn.source || !newConn.target) return;
        const sourceOutput = newConn.sourceHandle || "next";
        if (!validateEdgeConnection(newConn.source, newConn.target, sourceOutput, oldEdge.id, true)) {
          return;
        }
        const snap = captureSnapshot();
        const scope = scopePathRef.current;
        delete edgeRoutesRef.current[posKey(scope, oldEdge.id)];
        if (scope.length === 0) delete edgeRoutesRef.current[oldEdge.id];
        const prevYaml = yamlTextRef.current;
        updateScopeWithoutHistory((sn, se) => ({
          nodes: sn,
          edges: se.map((e) =>
            e.id === oldEdge.id
              ? {
                  ...e,
                  source: newConn.source!,
                  source_output: sourceOutput,
                  target: newConn.target!,
                }
              : e
          ),
        }));
        if (yamlTextRef.current !== prevYaml) {
          historyRecord(snap);
        }
      },
      [captureSnapshot, historyRecord, updateScopeWithoutHistory, validateEdgeConnection]
    );

    const handleConnectStart = useCallback(
      (_event: MouseEvent | TouchEvent, params: OnConnectStartParams) => {
        connectStartRef.current = params.nodeId
          ? { nodeId: params.nodeId, handleId: params.handleId ?? null }
          : null;
      },
      []
    );

    const handleConnectEnd = useCallback(
      (event: MouseEvent | TouchEvent, connectionState: FinalConnectionState) => {
        const startInfo = connectStartRef.current;
        connectStartRef.current = null;
        if (isReadonlyRef.current || connectionState?.isValid) return;

        const target = event.target as HTMLElement | null;
        if (!target || !target.classList.contains("react-flow__pane")) return;

        const sourceId = startInfo?.nodeId ?? connectionState?.fromNode?.id;
        if (!sourceId) return;
        const docNow = parseDoc(yamlTextRef.current);
        const container = docNow ? getScopeContainer(docNow, scopePathRef.current) : null;
        if (!container) return;
        const { nodes: scopeNodes } = ensureScopeControlNodes(container.nodes, container.edges);
        const srcNode = scopeNodes.find((n) => n.id === sourceId);
        if (!srcNode || inferNodeKind(srcNode) === "end") return;

        const point =
          "changedTouches" in event && event.changedTouches[0]
            ? { x: event.changedTouches[0].clientX, y: event.changedTouches[0].clientY }
            : { x: (event as MouseEvent).clientX, y: (event as MouseEvent).clientY };
        const flowPos = rfInstanceRef.current?.screenToFlowPosition(point) ?? { x: 240, y: 180 };
        const screenX = Math.max(12, Math.min(point.x, window.innerWidth - 188));
        const screenY = Math.max(12, Math.min(point.y, window.innerHeight - 116));

        setQuickConnect({
          open: true,
          screenX,
          screenY,
          flowPos: { x: Math.round(flowPos.x), y: Math.round(flowPos.y) },
          sourceId,
          sourceHandle: startInfo?.handleId ?? connectionState?.fromHandle?.id ?? "next",
        });
      },
      [parseDoc]
    );

    const insertNodeOnEdge = useCallback(
      (edgeId: string) => {
        if (isReadonlyRef.current) return;
        const docNow = parseDoc(yamlTextRef.current);
        if (!docNow) return;
        const scope = scopePathRef.current;
        const container = getScopeContainer(docNow, scope);
        if (!container) return;
        const { nodes: sn, edges: se } = ensureScopeControlNodes(container.nodes, container.edges);
        const targetEdge = se.find((e) => e.id === edgeId);
        if (!targetEdge) return;

        const snap = captureSnapshot();
        const workCount = sn.filter((n) => {
          const k = inferNodeKind(n);
          return k !== "start" && k !== "end";
        }).length;
        const order = workCount + 1;
        let id = `node-${order}`;
        let suffix = order;
        while (sn.some((n) => n.id === id)) {
          suffix += 1;
          id = `node-${suffix}`;
        }
        const newNode: StudioNodeData = {
          id,
          order,
          name: `新节点 ${order}`,
          kind: "task",
          outputs: defaultOutputsForKind("task"),
          agent: DEFAULT_WORKER_AGENT,
        };

        const srcPos = positionsRef.current[posKey(scope, targetEdge.source)];
        const tgtPos = positionsRef.current[posKey(scope, targetEdge.target)];
        const activeDir = directionRef.current;
        const newSize = estimateStudioNodeSize(
          { id, order, kind: "task", outputs: defaultOutputsForKind("task") },
          { direction: activeDir }
        );
        const insertPos: Point =
          srcPos && tgtPos
            ? {
                x: Math.round((srcPos.x + tgtPos.x) / 2),
                y: Math.round((srcPos.y + tgtPos.y) / 2),
              }
            : { x: 260, y: 180 };
        positionsRef.current[posKey(scope, id)] = insertPos;

        // 计算目标节点及其下游可达节点（BFS 排除 source 防止回边反推上游）
        const downstreamSet = new Set<string>();
        const queue: string[] = [targetEdge.target];
        while (queue.length > 0) {
          const cur = queue.shift()!;
          if (cur === targetEdge.source || downstreamSet.has(cur)) continue;
          downstreamSet.add(cur);
          for (const e of se) {
            if (e.source === cur && e.target !== targetEdge.source && !downstreamSet.has(e.target)) {
              queue.push(e.target);
            }
          }
        }
        const downstreamIds = Array.from(downstreamSet);
        const flatPositions: Record<string, Point> = {};
        const sizes: Record<string, { width: number; height: number }> = {};
        const layoutInputs = new Map(toLayoutInputs(sn).map((li) => [li.id, li]));
        const rfNodeMap = new Map(nodesRef.current.map((n) => [n.id, n]));
        for (const n of sn) {
          const p = positionsRef.current[posKey(scope, n.id)];
          if (p) flatPositions[n.id] = p;
          const rfn = rfNodeMap.get(n.id);
          sizes[n.id] =
            rfn?.measured?.width && rfn?.measured?.height
              ? { width: rfn.measured.width, height: rfn.measured.height }
              : estimateStudioNodeSize(layoutInputs.get(n.id)!, { direction: activeDir });
        }

        const shifted = pushDownstreamPositions({
          insertedRect: { id, x: insertPos.x, y: insertPos.y, width: newSize.width, height: newSize.height },
          downstreamIds,
          positions: flatPositions,
          sizes,
          direction: activeDir,
          gap: 56,
        });
        for (const [sid, pt] of Object.entries(shifted)) {
          positionsRef.current[posKey(scope, sid)] = pt;
        }

        // 清除受影响边的旧预计算路由
        delete edgeRoutesRef.current[posKey(scope, edgeId)];
        if (scope.length === 0) delete edgeRoutesRef.current[edgeId];
        dropEdgeRoutesForNodes(
          new Set([targetEdge.source, targetEdge.target, ...Object.keys(shifted)]),
          scope,
          se
        );

        applyScopeGraph(docNow, scope, (curNodes, curEdges) => {
          const nextNodes = [...curNodes];
          const tgtIdx = nextNodes.findIndex((n) => n.id === targetEdge.target);
          if (tgtIdx >= 0) nextNodes.splice(tgtIdx, 0, newNode);
          else nextNodes.push(newNode);

          const e1: StudioEdgeData = {
            id: `e-${targetEdge.source}-${id}-${Date.now().toString(36).slice(-3)}`,
            source: targetEdge.source,
            source_output: targetEdge.source_output || "next",
            target: id,
            label: targetEdge.label,
          };
          const e2: StudioEdgeData = {
            id: `e-${id}-${targetEdge.target}-${Date.now().toString(36).slice(-3)}`,
            source: id,
            source_output: "next",
            target: targetEdge.target,
          };
          return {
            nodes: nextNodes,
            edges: curEdges.filter((e) => e.id !== edgeId).concat([e1, e2]),
          };
        });
        const { doc: sanitized } = sanitizeWorkflowDoc(docNow);
        const nextYaml = dumpWorkflowYaml(sanitized);
        historyRecord(snap);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
        setLayoutSig(serializeLayoutSignature(positionsRef.current, activeDir));
        selectedNodeIdRef.current = id;
        selectedNodeIdsRef.current = [id];
        setSelectedNodeId(id);
        setSelectedNodeIds([id]);
        setSelectedEdgeId(null);
        setInspectorTab("props");
      },
      [captureSnapshot, dropEdgeRoutesForNodes, historyRecord, parseDoc]
    );

    insertNodeOnEdgeRef.current = insertNodeOnEdge;

    const addNode = useCallback(
      (
        kind: "task" | "workflow",
        options?: { flowPos?: Point; connectFrom?: { sourceId: string; sourceHandle: string } }
      ) => {
        if (isReadonlyRef.current) return;
        const docNow = parseDoc(yamlTextRef.current);
        if (!docNow) return;
        const scope = scopePathRef.current;
        const container = getScopeContainer(docNow, scope);
        if (!container) return;
        const { nodes: sn, edges: se } = ensureScopeControlNodes(container.nodes, container.edges);

        const snap = captureSnapshot();
        const workCount = sn.filter((n) => {
          const k = inferNodeKind(n);
          return k !== "start" && k !== "end";
        }).length;
        const order = workCount + 1;
        const prefix = kind === "workflow" ? "subflow" : "node";
        let id = `${prefix}-${order}`;
        let suffix = order;
        while (sn.some((n) => n.id === id)) {
          suffix += 1;
          id = `${prefix}-${suffix}`;
        }
        const newNode: StudioNodeData =
          kind === "workflow"
            ? {
                id,
                order,
                name: `子工作流 ${order}`,
                kind: "workflow",
                outputs: defaultOutputsForKind("workflow"),
                workflow: createDefaultSubWorkflow(order),
              }
            : {
                id,
                order,
                name: `新节点 ${order}`,
                kind: "task",
                outputs: defaultOutputsForKind("task"),
                agent: DEFAULT_WORKER_AGENT,
              };

        const activeDir = directionRef.current;
        const newSize = estimateStudioNodeSize(
          { id, order, kind, outputs: defaultOutputsForKind(kind) },
          { direction: activeDir }
        );

        let desiredPos: Point;
        if (options?.flowPos) {
          desiredPos = {
            x: Math.round(options.flowPos.x - newSize.width / 2),
            y: Math.round(options.flowPos.y - 24),
          };
        } else {
          const hostRect = canvasHostRef.current?.getBoundingClientRect();
          const centerFlow =
            hostRect && rfInstanceRef.current
              ? rfInstanceRef.current.screenToFlowPosition({
                  x: hostRect.left + hostRect.width / 2,
                  y: hostRect.top + hostRect.height / 2,
                })
              : { x: 360, y: 240 };
          desiredPos = {
            x: Math.round(centerFlow.x - newSize.width / 2),
            y: Math.round(centerFlow.y - newSize.height / 2),
          };
        }

        const existingRects = getNodeRectsForIds(sn.map((n) => n.id));
        const openPos = options?.flowPos
          ? desiredPos
          : findOpenNodePosition(desiredPos, newSize, existingRects, 40);
        positionsRef.current[posKey(scope, id)] = openPos;

        applyScopeGraph(docNow, scope, (curNodes, curEdges) => {
          const endIdx = curNodes.findIndex((n) => inferNodeKind(n) === "end");
          const nextNodes = [...curNodes];
          if (endIdx >= 0) {
            nextNodes.splice(endIdx, 0, newNode);
          } else {
            nextNodes.push(newNode);
          }
          const nextEdges = [...curEdges];
          if (options?.connectFrom) {
            const { sourceId, sourceHandle } = options.connectFrom;
            const dup = se.some(
              (e) =>
                e.source === sourceId &&
                (e.source_output || "next") === sourceHandle &&
                e.target === id
            );
            if (!dup) {
              nextEdges.push({
                id: `e-${sourceId}-${sourceHandle}-${id}-${Date.now().toString(36).slice(-4)}`,
                source: sourceId,
                source_output: sourceHandle || "next",
                target: id,
              });
            }
          }
          return { nodes: nextNodes, edges: nextEdges };
        });

        const { doc: sanitized } = sanitizeWorkflowDoc(docNow);
        const nextYaml = dumpWorkflowYaml(sanitized);
        historyRecord(snap);
        yamlTextRef.current = nextYaml;
        setYamlText(nextYaml);
        setLayoutSig(serializeLayoutSignature(positionsRef.current, activeDir));
        selectedNodeIdRef.current = id;
        selectedNodeIdsRef.current = [id];
        setSelectedNodeId(id);
        setSelectedNodeIds([id]);
        setSelectedEdgeId(null);
        setInspectorTab("props");
      },
      [captureSnapshot, getNodeRectsForIds, historyRecord, parseDoc]
    );

    const handleQuickConnectCreate = useCallback(
      (kind: "task" | "workflow") => {
        if (!quickConnect) return;
        const { flowPos, sourceId, sourceHandle } = quickConnect;
        setQuickConnect(null);
        addNode(kind, { flowPos, connectFrom: { sourceId, sourceHandle } });
      },
      [addNode, quickConnect]
    );

    const mutateSelectedNode = (
      fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
    ) => {
      if (!selectedNodeId) return;
      updateScope((sn, se) => {
        let nextEdges = se;
        const nextNodes = sn.map((n) => {
          if (n.id !== selectedNodeId) return n;
          const copy: StudioNodeData = {
            ...n,
            outputs: n.outputs ? n.outputs.map((p) => ({ ...p })) : undefined,
            artifacts: n.artifacts ? n.artifacts.map((a) => ({ ...a })) : undefined,
            review_gate: (n.review_gate ?? n.human_review)
              ? {
                  ...(n.review_gate ?? n.human_review)!,
                  artifacts: [...((n.review_gate ?? n.human_review)!.artifacts ?? [])],
                  checklist: (n.review_gate ?? n.human_review)!.checklist
                    ? [...(n.review_gate ?? n.human_review)!.checklist!]
                    : undefined,
                }
              : undefined,
            human_review: undefined,
            on_failure: n.on_failure ? { ...n.on_failure } : undefined,
            constraints: n.constraints
              ? {
                  ...n.constraints,
                  allowed_agents: n.constraints.allowed_agents
                    ? [...n.constraints.allowed_agents]
                    : undefined,
                }
              : undefined,
            workflow: n.workflow
              ? {
                  ...n.workflow,
                  orchestrator: n.workflow.orchestrator
                    ? { ...n.workflow.orchestrator }
                    : undefined,
                }
              : undefined,
          };
          const updatedEdges = fn(copy, nextEdges);
          if (updatedEdges) {
            nextEdges = updatedEdges;
          }
          return copy;
        });
        return { nodes: nextNodes, edges: nextEdges };
      });
    };

    const handleFormatAndCleanYaml = () => {
      const cleaned = sanitizeWorkflowYaml(yamlText);
      if (!cleaned) {
        toast.err("YAML 语法无效，无法格式化");
        return;
      }
      setYamlText(cleaned.yaml);
      if (cleaned.strippedCount > 0) {
        toast.ok(`已格式化并清理 ${cleaned.strippedCount} 项由 Agent 统一管理的冗余字段`);
      } else {
        toast.ok("YAML 已格式化");
      }
    };

    const handleValidate = async () => {
      const cleaned = sanitizeWorkflowYaml(yamlText);
      if (!cleaned) {
        toast.err("YAML 语法无效");
        return;
      }
      const res = await api.validateWorkflowYaml(cleaned.yaml);
      if (res.valid) {
        const extra =
          cleaned.strippedCount > 0
            ? `（发布时将自动清理 ${cleaned.strippedCount} 项冗余字段）`
            : "";
        toast.ok(`校验通过 · ${res.id}@${res.version}（${res.node_count} 节点）${extra}`);
      } else {
        toast.err(`校验失败：${res.error}`);
      }
    };

    const publishSanitizedDoc = useCallback(
      async (
        cleanedDoc: StudioWorkflowDoc,
        cleanedYaml: string,
        successPrefix = "已发布",
        targetHostId: HostId = LOCAL_HOST_ID
      ): Promise<boolean> => {
        if (targetHostId !== LOCAL_HOST_ID) {
          if (getHostStatus(targetHostId).phase !== "connected") {
            toast.err(`目标主机「${resolveHostDisplayName(targetHostId, hosts)}」当前离线，无法发布`);
            return false;
          }
          const secretFindings = detectPlaintextSecretsInYaml(cleanedYaml);
          if (secretFindings.length > 0) {
            toast.err(
              `检测到疑似明文凭据（${secretFindings.slice(0, 3).join("；")}${secretFindings.length > 3 ? ` 等 ${secretFindings.length} 处` : ""}），已拦截跨机发布，请改用 \${ENV} 或 vault: 引用`
            );
            return false;
          }
        }
        setPublishing(true);
        try {
          const hostApi = api.forHost(targetHostId);
          const res = await hostApi.validateWorkflowYaml(cleanedYaml);
          if (!res.valid) {
            toast.err(`校验失败：${res.error}`);
            return false;
          }

          const layoutPayload = serializeLayoutJson(
            positionsRef.current,
            directionRef.current,
            edgeRoutesRef.current
          );
          const entry = await hostApi.marketPublishFromYaml(
            cleanedDoc.id,
            cleanedDoc.name || cleanedDoc.id,
            cleanedDoc.version || "1.0.0",
            cleanedDoc.description ?? "",
            ["studio"],
            cleanedYaml,
            layoutPayload
          );
          const publishedKey = `${entry.id}@${entry.version}`;
          if (targetHostId === LOCAL_HOST_ID) {
            const curSig = serializeLayoutSignature(positionsRef.current, directionRef.current);
            yamlTextRef.current = cleanedYaml;
            setYamlText(cleanedYaml);
            setBaselineYaml(cleanedYaml);
            setBaselineLayoutSig(curSig);
            setLayoutSig(curSig);
            setActiveEntryKey(publishedKey);
            setIsNewDraft(false);
            // 草稿发布成功后，将当前编排助手会话重绑为正式工作流
            void bindStudioCopilotSessionWorkflow({
              workflowId: entry.id,
              workflowName: entry.name || entry.id,
              entryKey: publishedKey,
              isDraft: false,
            });
            await onPublished();
            toast.ok(`${successPrefix} ${entry.name} (${publishedKey})`);
          } else {
            const hostName = resolveHostDisplayName(targetHostId, hosts);
            toast.ok(
              `${successPrefix}至「${hostName}」：${entry.name} (${publishedKey})（本机草稿尚未保存）`
            );
          }
          return true;
        } catch (e) {
          toast.err(`发布失败：${String(e)}`);
          return false;
        } finally {
          setPublishing(false);
        }
      },
      [onPublished, hosts]
    );

    const openRenamePublishModal = useCallback(
      (sourceDoc: StudioWorkflowDoc, afterSuccess?: () => void) => {
        const suggestion = suggestForkWorkflowIdentity(sourceDoc, marketEntries);
        setRenameWfName(suggestion.name);
        setRenameWfId(suggestion.id);
        setRenameWfVersion(suggestion.version);
        setRenameTargetHostId(LOCAL_HOST_ID);
        setRenameSourceLabel(
          `${sourceDoc.name || sourceDoc.id} (${sourceDoc.id}@${sourceDoc.version || "1.0.0"})`
        );
        renameAfterPublishRef.current = afterSuccess ?? null;
        setRenamePublishOpen(true);
      },
      [marketEntries]
    );

    const handlePublish = useCallback(
      async (afterSuccess?: () => void): Promise<boolean> => {
        const cleaned = sanitizeWorkflowYaml(yamlText);
        if (!cleaned) {
          toast.err("YAML 语法无效");
          return false;
        }
        if (isBuiltinWorkflowId(cleaned.doc.id, marketEntries)) {
          openRenamePublishModal(cleaned.doc, afterSuccess);
          return false;
        }
        const ok = await publishSanitizedDoc(cleaned.doc, cleaned.yaml, "已发布", LOCAL_HOST_ID);
        if (ok) {
          afterSuccess?.();
        }
        return ok;
      },
      [marketEntries, openRenamePublishModal, publishSanitizedDoc, yamlText]
    );

    const handleOpenPublishToHost = () => {
      const cleaned = sanitizeWorkflowYaml(yamlText);
      if (!cleaned) {
        toast.err("YAML 语法无效");
        return;
      }
      if (isBuiltinWorkflowId(cleaned.doc.id, marketEntries)) {
        openRenamePublishModal(cleaned.doc);
        return;
      }
      setPublishTargetHostId(LOCAL_HOST_ID);
      setPublishTargetModalOpen(true);
    };

    const isPublishTargetOnline =
      publishTargetHostId === LOCAL_HOST_ID ||
      (statuses[publishTargetHostId]?.phase === "connected");
    const isRenameTargetOnline =
      renameTargetHostId === LOCAL_HOST_ID ||
      (statuses[renameTargetHostId]?.phase === "connected");

    const handleConfirmPublishToHost = async () => {
      if (!isPublishTargetOnline) {
        toast.err("目标远端主机当前离线，无法发布");
        return;
      }
      const cleaned = sanitizeWorkflowYaml(yamlText);
      if (!cleaned) {
        toast.err("YAML 语法无效");
        return;
      }
      const ok = await publishSanitizedDoc(
        cleaned.doc,
        cleaned.yaml,
        "已发布",
        publishTargetHostId
      );
      if (ok) {
        setPublishTargetModalOpen(false);
      }
    };

    const handleConfirmRenamePublish = async () => {
      if (!isRenameTargetOnline) {
        toast.err("目标远端主机当前离线，无法发布");
        return;
      }
      const cleanId = renameWfId.trim();
      const cleanName = renameWfName.trim();
      const cleanVer = renameWfVersion.trim() || "1.0.0";
      if (!isValidSlug(cleanId) || isBuiltinWorkflowId(cleanId, marketEntries)) return;

      const parsed = parseDoc();
      if (!parsed) {
        toast.err("YAML 语法无效，无法发布");
        return;
      }
      const forked: StudioWorkflowDoc = {
        ...parsed,
        id: cleanId,
        name: cleanName || cleanId,
        version: cleanVer,
      };
      const { doc: sanitized } = sanitizeWorkflowDoc(forked);
      const nextYaml = dumpWorkflowYaml(sanitized);
      const ok = await publishSanitizedDoc(
        sanitized,
        nextYaml,
        "已重命名并发布",
        renameTargetHostId
      );
      if (ok) {
        setRenamePublishOpen(false);
        // 仅当发布目标为本机时才消费未保存离开回调，远端发布保留本机未保存守卫
        if (renameTargetHostId === LOCAL_HOST_ID) {
          const after = renameAfterPublishRef.current;
          renameAfterPublishRef.current = null;
          after?.();
        }
      }
    };

    // 跨平台快捷键：保存发布 / 撤销 / 重做 / 复制 / 粘贴 / 克隆 / 适配视图 / 方向键微调
    useEffect(() => {
      const onKeyDown = (e: KeyboardEvent) => {
        // 页面保活隐藏时不响应全局画布快捷键，避免误操作隐藏草稿
        if (!isVisibleRef.current) return;
        const el = e.target as HTMLElement | null;
        const tag = el?.tagName;
        const isTyping =
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          Boolean(el?.isContentEditable);
        const hasTextSelection = Boolean(window.getSelection()?.toString());

        if (matchesShortcut(e, "studioSave")) {
          e.preventDefault();
          void handlePublish();
          return;
        }
        if (matchesShortcut(e, "studioFitView")) {
          e.preventDefault();
          rfInstanceRef.current?.fitView({ padding: 0.2, duration: 220 });
          return;
        }
        if (isTyping) return;

        if (matchesShortcut(e, "studioRedo")) {
          e.preventDefault();
          handleRedo();
        } else if (matchesShortcut(e, "studioUndo")) {
          e.preventDefault();
          handleUndo();
        } else if (matchesShortcut(e, "studioCopy") && !hasTextSelection) {
          if (selectedNodeIdsRef.current.length > 0 && handleCopyNodes()) {
            e.preventDefault();
          }
        } else if (matchesShortcut(e, "studioPaste") && !hasTextSelection) {
          if (clipboardRef.current && handlePasteNodes()) {
            e.preventDefault();
          }
        } else if (matchesShortcut(e, "studioDuplicate")) {
          if (selectedNodeIdsRef.current.length > 0 && handleDuplicateNodes()) {
            e.preventDefault();
          }
        } else if (
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          !e.shiftKey &&
          e.key.toLowerCase() === "f"
        ) {
          e.preventDefault();
          rfInstanceRef.current?.fitView({ padding: 0.2, duration: 220 });
        } else if (
          !isReadonlyRef.current &&
          !e.metaKey &&
          !e.ctrlKey &&
          !e.altKey &&
          selectedNodeIdsRef.current.length > 0 &&
          (e.key === "ArrowUp" ||
            e.key === "ArrowDown" ||
            e.key === "ArrowLeft" ||
            e.key === "ArrowRight")
        ) {
          e.preventDefault();
          const step = e.shiftKey ? 16 : 4;
          const dx = e.key === "ArrowLeft" ? -step : e.key === "ArrowRight" ? step : 0;
          const dy = e.key === "ArrowUp" ? -step : e.key === "ArrowDown" ? step : 0;
          const updates: Record<string, Point> = {};
          const scope = scopePathRef.current;
          for (const id of selectedNodeIdsRef.current) {
            const p = positionsRef.current[posKey(scope, id)];
            if (p) {
              updates[id] = { x: p.x + dx, y: p.y + dy };
            }
          }
          applyBatchPositions(updates, true, 400);
        }
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [
      applyBatchPositions,
      handleCopyNodes,
      handleDuplicateNodes,
      handlePasteNodes,
      handlePublish,
      handleRedo,
      handleUndo,
    ]);

    const doc = parsedDocMemo;
    const diagnostics = useMemo(() => lintWorkflowDoc(doc, agents), [doc, agents]);
    const errorCount = diagnostics.filter((d) => d.severity === "error").length;
    const warnCount = diagnostics.filter((d) => d.severity === "warn").length;
    const workflowInputKeys = useMemo(() => Object.keys(doc?.inputs ?? {}), [doc]);

    /** 导出当前作用域画布为 PNG 图片（覆盖全部节点、连线与连线标签） */
    const handleExportCanvasImage = async () => {
      if (exportingImage) return;
      setExportingImage(true);
      try {
        const res = await exportFlowCanvasImage({
          container: canvasHostRef.current,
          fileName: `${doc?.id || "workflow"}-canvas`,
        });
        if (res.saved) {
          toast.ok(res.path ? `已导出画布图片：${res.path}` : "已导出画布图片");
        }
      } catch (e) {
        toast.err(`导出画布图片失败：${e instanceof Error ? e.message : String(e)}`);
      } finally {
        setExportingImage(false);
      }
    };

    const runHostOnline =
      runHostId === LOCAL_HOST_ID || statuses[runHostId]?.phase === "connected";

    // 主机掉线时清除该主机的运行时自动拉取记录，待下次重连时重新同步
    useEffect(() => {
      if (runHostId !== LOCAL_HOST_ID && !runHostOnline) {
        attemptedRuntimeRefreshRef.current.delete(runHostId);
      }
    }, [runHostId, runHostOnline]);

    // 试跑弹窗切换目标主机时动态拉取目标主机工作区与运行时缓存（不依赖整个 statuses/runtimeConfigsByHost 对象，防无限循环）
    useEffect(() => {
      if (!runModalOpen) return;
      const targetHostId = runHostId;
      if (targetHostId === LOCAL_HOST_ID) {
        setRunWsLoading(false);
        setRunWorkspaceId((prev) =>
          prev && workspaces.some((w) => w.id === prev)
            ? prev
            : activeWorkspaceId ?? workspaces[0]?.id ?? ""
        );
        return;
      }
      if (!runHostOnline) {
        setRunRemoteWorkspaces([]);
        setRunWorkspaceId("");
        setRunWsLoading(false);
        return;
      }
      if (!attemptedRuntimeRefreshRef.current.has(targetHostId)) {
        attemptedRuntimeRefreshRef.current.add(targetHostId);
        void refreshHostRuntimes(targetHostId).catch(() => {});
      }
      const gen = ++runScopeGenRef.current;
      setRunWsLoading(true);
      void api
        .forHost(targetHostId)
        .listWorkspaces()
        .then((list) => {
          if (runScopeGenRef.current !== gen || runHostIdRef.current !== targetHostId) return;
          setRunRemoteWorkspaces(list);
          setRunWorkspaceId((prev) =>
            prev && list.some((w) => w.id === prev) ? prev : list[0]?.id ?? ""
          );
        })
        .catch((e) => {
          if (runScopeGenRef.current === gen && runHostIdRef.current === targetHostId) {
            setRunRemoteWorkspaces([]);
            setRunWorkspaceId("");
            toast.err(`加载目标主机项目失败：${String(e)}`);
          }
        })
        .finally(() => {
          if (runScopeGenRef.current === gen && runHostIdRef.current === targetHostId) {
            setRunWsLoading(false);
          }
        });
    }, [runModalOpen, runHostId, runHostOnline, workspaces, activeWorkspaceId]);

    const runTargetWorkspaces = runHostId === LOCAL_HOST_ID ? workspaces : runRemoteWorkspaces;
    const runTargetRuntimes =
      runHostId === LOCAL_HOST_ID ? runtimeConfigs : runtimeConfigsByHost[runHostId] ?? [];
    const runReadyRuntimeNames = useMemo(
      () =>
        runTargetRuntimes
          .filter((r) => r.status === "ready")
          .map((r) => resolveRuntimeDisplayName(runTargetRuntimes, r.runtime_id)),
      [runTargetRuntimes]
    );

    const targetHostSelectOptions = useMemo(
      () => [
        { value: LOCAL_HOST_ID, label: "本机" },
        ...hosts.map((h) => {
          const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
          return {
            value: h.id,
            label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
            disabled: st.phase !== "connected",
          };
        }),
      ],
      [hosts, statuses]
    );

    const handleOpenQuickRun = () => {
      if (!hasRemoteHosts && workspaces.length === 0) {
        toast.warn("请先在左侧添加至少一个本地或远端项目，再试跑工作流");
        return;
      }
      if (errorCount > 0) {
        setProblemsOpen(true);
        toast.warn(`当前工作流存在 ${errorCount} 处校验错误，请先修复后再试跑`);
        return;
      }
      runScopeGenRef.current += 1;
      runHostIdRef.current = LOCAL_HOST_ID;
      setRunHostId(LOCAL_HOST_ID);
      const targetWs = activeWorkspaceId ?? workspaces[0]?.id ?? "";
      setRunWorkspaceId(targetWs);
      const parsedFields = extractWorkflowInputs(yamlText);
      setRunInputs(buildDefaultInputValues(parsedFields));
      setRunInvalidKeys([]);
      setRunCustomFlowId("");
      setRunModalOpen(true);
    };

    const handleConfirmQuickRun = async () => {
      if (!onRunWorkflowYaml || !runWorkspaceId) return;
      const cleaned = sanitizeWorkflowYaml(yamlText);
      if (!cleaned) {
        toast.err("YAML 语法无效，无法启动试跑");
        return;
      }
      const fields = extractWorkflowInputs(cleaned.yaml);
      const missing = findMissingRequiredInputs(fields, runInputs);
      if (missing.length > 0) {
        setRunInvalidKeys(missing.map((m) => m.key));
        toast.err(formatMissingRequiredInputs(missing));
        return;
      }
      setRunningDraft(true);
      try {
        const payload = serializeLaunchInputs(fields, runInputs);
        const finalYaml = applyOrchestrationModeOverride(cleaned.yaml, runOrchMode || undefined);
        await onRunWorkflowYaml(
          runWorkspaceId,
          finalYaml,
          payload,
          runCustomFlowId.trim() || undefined,
          runHostId
        );
        setRunModalOpen(false);
        setRunOrchMode("");
        setRunInvalidKeys([]);
        toast.ok(
          runHostId === LOCAL_HOST_ID
            ? "已启动试跑并打开运行画布"
            : `已在「${resolveHostDisplayName(runHostId, hosts)}」启动试跑并打开画布`
        );
      } catch (e) {
        toast.err(`启动试跑失败：${String(e)}`);
      } finally {
        setRunningDraft(false);
      }
    };

    const handleJumpToDiagnostic = (diag: StudioDiagnostic) => {
      layoutReqIdRef.current += 1;
      setScopePath(diag.scopePath);
      if (diag.nodeId) {
        selectSingleNode(diag.nodeId);
      } else {
        setInspectorTab("workflow");
      }
      scheduleFitView(180);
    };
    const scopeContainer = doc ? getScopeContainer(doc, scopePath) : null;
    const activeScope = scopeContainer
      ? ensureScopeControlNodes(scopeContainer.nodes, scopeContainer.edges)
      : null;
    const activeNode = activeScope?.nodes.find((n) => n.id === selectedNodeId) ?? null;
    const activeEdge = activeScope?.edges.find((e) => e.id === selectedEdgeId) ?? null;
    const allArtifactRefs = useMemo(() => collectAllArtifactRefs(doc), [doc]);

    const newWfIdTrimmed = newWfId.trim();
    const newWfIdBuiltin = isBuiltinWorkflowId(newWfIdTrimmed, marketEntries);
    const newWfIdValid = isValidSlug(newWfIdTrimmed) && !newWfIdBuiltin;

    const renameWfIdTrimmed = renameWfId.trim();
    const renameWfIdBuiltin = isBuiltinWorkflowId(renameWfIdTrimmed, marketEntries);
    const renameWfIdValid = isValidSlug(renameWfIdTrimmed) && !renameWfIdBuiltin;
    const renameWillOverwriteCustom =
      renameWfIdValid &&
      marketEntries.some(
        (m) =>
          !isBuiltinWorkflowEntry(m) &&
          m.id === renameWfIdTrimmed &&
          m.version === (renameWfVersion.trim() || "1.0.0")
      );

    const parentStudioScopeLabel =
      scopePath.length <= 1
        ? doc?.name || doc?.id || "主流程"
        : scopeContainer?.breadcrumbs[scopeContainer.breadcrumbs.length - 2]?.name ??
          scopePath[scopePath.length - 2];

    const handleBackToParentScope = () => {
      layoutReqIdRef.current += 1;
      setScopePath((prev) => prev.slice(0, -1));
      setSelectedNodeId(null);
      setSelectedNodeIds([]);
      setSelectedEdgeId(null);
      setHoveredNodeId(null);
      setHoveredEdgeId(null);
      scheduleFitView();
    };

    const handleConfirmPublishAndLeave = async () => {
      if (!pendingLeave) return;
      const proceed = pendingLeave.onProceed;
      if (isCurrentBuiltin) {
        setPendingLeave(null);
        await handlePublish(proceed);
        return;
      }
      const ok = await handlePublish();
      if (ok) {
        setPendingLeave(null);
        proceed();
      }
    };

    const handleConfirmDiscardAndLeave = () => {
      if (!pendingLeave) return;
      const proceed = pendingLeave.onProceed;
      setPendingLeave(null);
      setIsNewDraft(false);
      setBaselineYaml(yamlText);
      setBaselineLayoutSig(layoutSig);
      isDirtyRef.current = false;
      onDirtyChange?.(false);
      proceed();
    };

    return (
      <div className="zf-studio-root" ref={studioRootRef}>
        {/* 主体：左画布圆角 Sheet + 8px 柔和拖拽缝隙 + 右属性检查器圆角 Sheet */}
        <div className={`zf-studio-split ${resizingInspector ? "is-resizing" : ""}`.trim()}>
          <Sheet className="zf-studio-canvas-col" ariaLabel="编排画布">
            <SheetHeader leadingSlot={leadingSlot} className="zf-studio-canvas-header">
              <div className="zf-studio-header-bar" data-tauri-drag-region>
                <div className="zf-studio-header-left" data-tauri-drag-region>
                  <StudioWorkflowSwitcher
                    marketEntries={marketEntries}
                    activeEntryKey={activeEntryKey}
                    currentWorkflowName={doc?.name ?? ""}
                    currentWorkflowId={doc?.id ?? ""}
                    currentWorkflowVersion={doc?.version ?? "1.0.0"}
                    isBuiltinCurrent={isCurrentBuiltin}
                    isDirty={isDirty}
                    onSelectEntry={handleSelectWorkflowFromSwitcher}
                  />

                  <Button
                    variant="ghost"
                    size="icon"
                    title="新建工作流"
                    aria-label="新建工作流"
                    onClick={handleRequestNewCanvas}
                  >
                    <FilePlus2 size={14} strokeWidth={1.5} />
                  </Button>

                  <span className="zf-studio-toolbar-sep" aria-hidden="true" />

                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={isCurrentBuiltin || !canUndo}
                    title={`撤销 (${formatShortcut("studioUndo")})`}
                    aria-label="撤销"
                    onClick={handleUndo}
                  >
                    <Undo2 size={13} strokeWidth={1.5} />
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={isCurrentBuiltin || !canRedo}
                    title={`重做 (${formatShortcut("studioRedo")})`}
                    aria-label="重做"
                    onClick={handleRedo}
                  >
                    <Redo2 size={13} strokeWidth={1.5} />
                  </Button>

                  <span className="zf-studio-toolbar-sep" aria-hidden="true" />

                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={isCurrentBuiltin}
                    title="添加任务节点"
                    onClick={() => addNode("task")}
                  >
                    <Plus size={12} strokeWidth={1.5} /> 节点
                  </Button>
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={isCurrentBuiltin}
                    title="添加子流程容器节点"
                    onClick={() => addNode("workflow")}
                  >
                    <FolderTree size={12} strokeWidth={1.5} /> 子流程
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={isCurrentBuiltin}
                    title="自动拓扑布局"
                    aria-label="自动拓扑布局"
                    onClick={autoTopologicalLayout}
                  >
                    <LayoutGrid size={14} strokeWidth={1.5} />
                  </Button>
                </div>

                <div className="zf-studio-header-right" data-tauri-drag-region>
                  {isDirty && (activeEntryKey || baselineYaml) && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title="还原未发布修改"
                      onClick={handleRevertChanges}
                    >
                      <RotateCcw size={12} strokeWidth={1.5} /> 还原
                    </Button>
                  )}
                  <Button
                    variant="ghost"
                    size="icon"
                    title="校验工作流结构"
                    aria-label="校验工作流结构"
                    onClick={() => void handleValidate()}
                  >
                    <Check size={14} strokeWidth={1.5} />
                  </Button>
                  {onRunWorkflowYaml && (
                    <Button
                      variant="success"
                      size="sm"
                      title="试跑当前草稿"
                      onClick={handleOpenQuickRun}
                    >
                      <Play size={13} strokeWidth={1.5} /> 试跑
                    </Button>
                  )}
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={publishing}
                    className={!isCurrentBuiltin && isDirty ? "zf-studio-publish-dirty-btn" : undefined}
                    title={
                      isCurrentBuiltin
                        ? "只读模板，点击派生为可编辑副本"
                        : `发布到资产中心 (${formatShortcut("studioSave")})`
                    }
                    onClick={() => void handlePublish()}
                  >
                    <Upload size={13} strokeWidth={1.5} />
                    {publishing
                      ? "发布中..."
                      : isCurrentBuiltin
                      ? "派生副本"
                      : isDirty
                      ? "发布更改"
                      : "发布"}
                    {!isCurrentBuiltin && isDirty && !publishing && <span className="zf-studio-btn-dot" aria-hidden="true" />}
                  </Button>
                  {hasRemoteHosts && (
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={publishing}
                      title="选择目标主机发布"
                      onClick={handleOpenPublishToHost}
                    >
                      发布到…
                    </Button>
                  )}
                </div>
              </div>
            </SheetHeader>
            <div className="zf-studio-canvas" ref={canvasHostRef}>
              {scopePath.length > 0 && scopeContainer && (
                <>
                  <div className="zf-studio-canvas-scope-bar">
                    <button
                      type="button"
                      className="zf-studio-scope-crumb"
                      onClick={() => {
                        setScopePath([]);
                        setSelectedNodeId(null);
                        setSelectedEdgeId(null);
                        scheduleFitView();
                      }}
                    >
                      {doc?.name || doc?.id || "主流程"}
                    </button>
                    {scopeContainer.breadcrumbs.map((bc, idx) => {
                      const isLast = idx === scopeContainer.breadcrumbs.length - 1;
                      return (
                        <span key={bc.id} className="zf-studio-scope-crumb-wrap">
                          <ChevronRight size={12} style={{ color: "var(--zf-text-faint)" }} />
                          <button
                            type="button"
                            className={`zf-studio-scope-crumb ${isLast ? "is-current" : ""}`.trim()}
                            onClick={() => {
                              if (isLast) return;
                              setScopePath(scopePath.slice(0, idx + 1));
                              setSelectedNodeId(null);
                              setSelectedEdgeId(null);
                              scheduleFitView();
                            }}
                          >
                            <FolderTree size={11} />
                            <span>{bc.name}</span>
                          </button>
                        </span>
                      );
                    })}
                  </div>

                  <button
                    type="button"
                    className="zf-topo-back-parent-btn"
                    title={`返回上一级（${parentStudioScopeLabel}）`}
                    onClick={handleBackToParentScope}
                  >
                    <CornerUpLeft size={13} />
                    <span>返回上一级</span>
                  </button>
                </>
              )}

              <ReactFlow
                // 每个 ReactFlow 实例必须使用唯一 id：xyflow 会用它给 SVG marker 生成 id，
                // 多实例默认 id="1" 会导致隐藏视图的 marker 先占同名 id，Windows WebView2 下箭头消失
                id="zf-studio-flow"
                colorMode={resolvedMode}
                nodes={nodes}
                edges={edges}
                nodeTypes={NODE_TYPES}
                edgeTypes={EDGE_TYPES}
                nodesDraggable={!isCurrentBuiltin}
                nodesConnectable={!isCurrentBuiltin}
                edgesReconnectable={!isCurrentBuiltin}
                nodeDragThreshold={8}
                nodeClickDistance={8}
                selectNodesOnDrag={!isCurrentBuiltin}
                panOnDrag={interactMode === "pan"}
                selectionOnDrag={interactMode === "select"}
                selectionMode={SelectionMode.Partial}
                multiSelectionKeyCode={["Shift", "Meta", "Control"]}
                snapToGrid={gridSnap}
                snapGrid={[16, 16]}
                onNodesChange={handleNodesChange}
                onEdgesChange={handleEdgesChange}
                onConnect={onConnect}
                onReconnect={handleReconnect}
                onConnectStart={handleConnectStart}
                onConnectEnd={handleConnectEnd}
                onNodeClick={(_, n) => {
                  focusNodeInspector(n.id);
                }}
                onNodeDragStart={(_, n, draggedNodes) => {
                  isDraggingRef.current = true;
                  dragMovedRef.current = false;
                  setHoveredNodeId(null);
                  setHoveredEdgeId(null);
                  setQuickConnect(null);
                  if (!isReadonlyRef.current) {
                    // 取消正在进行的异步 ELK 布局，避免覆盖用户的手动拖拽
                    layoutReqIdRef.current += 1;
                    pendingElkRef.current = null;
                  }
                  dragStartSnapshotRef.current = isReadonlyRef.current ? null : captureSnapshot();
                  const startPos: Record<string, Point> = {};
                  const draggedIdSet = new Set<string>();
                  for (const dn of draggedNodes.length > 0 ? draggedNodes : [n]) {
                    draggedIdSet.add(dn.id);
                    const p = positionsRef.current[posKey(scopePathRef.current, dn.id)] ?? dn.position;
                    startPos[dn.id] = { x: p.x, y: p.y };
                  }
                  dragStartPositionsRef.current = startPos;
                  // 预计算与被拖拽节点相连的边 ID，避免在 mousemove 中调用 parseDoc / yaml.load
                  const touchedEdgeIds = new Set<string>();
                  for (const edge of edgesRef.current) {
                    if (draggedIdSet.has(edge.source) || draggedIdSet.has(edge.target)) {
                      touchedEdgeIds.add(edge.id);
                    }
                  }
                  dragEdgeIdsRef.current = touchedEdgeIds;
                  dragRoutesClearedRef.current = false;
                  focusNodeInspector(n.id);
                }}
                onNodeDrag={(_, n, draggedNodes) => {
                  if (isReadonlyRef.current) return;
                  const scope = scopePathRef.current;

                  // 首次拖动时立即移除受影响边的 ELK 预计算路由，切换为实时避障路由
                  if (!dragRoutesClearedRef.current && dragEdgeIdsRef.current.size > 0) {
                    dragRoutesClearedRef.current = true;
                    const touched = dragEdgeIdsRef.current;
                    for (const eid of touched) {
                      delete edgeRoutesRef.current[posKey(scope, eid)];
                      if (scope.length === 0) delete edgeRoutesRef.current[eid];
                    }
                    setEdges((prev) => {
                      let changed = false;
                      const next = prev.map((edge) => {
                        if (!touched.has(edge.id)) return edge;
                        if (!edge.data?.routePoints && !edge.data?.labelPos) return edge;
                        changed = true;
                        return {
                          ...edge,
                          data: {
                            ...edge.data,
                            routePoints: undefined,
                            labelPos: undefined,
                          },
                        };
                      });
                      return changed ? next : prev;
                    });
                  }

                  if (draggedNodes.length > 1) {
                    setSnapGuides([]);
                    for (const dn of draggedNodes) {
                      positionsRef.current[posKey(scope, dn.id)] = {
                        x: Math.round(dn.position.x),
                        y: Math.round(dn.position.y),
                      };
                      const sp = dragStartPositionsRef.current[dn.id];
                      if (sp && (Math.abs(sp.x - dn.position.x) > 0.5 || Math.abs(sp.y - dn.position.y) > 0.5)) {
                        dragMovedRef.current = true;
                      }
                    }
                    return;
                  }

                  const zoom = rfInstanceRef.current?.getZoom() ?? 1;
                  // 直接从 nodesRef / positionsRef 构建矩形，绝不在拖拽帧内解析 YAML
                  const allRects: NodeRect[] = nodesRef.current.map((item) => {
                    const pos = positionsRef.current[posKey(scope, item.id)] ?? item.position;
                    const size =
                      item.measured?.width && item.measured?.height
                        ? { width: item.measured.width, height: item.measured.height }
                        : estimateStudioNodeSize(
                            {
                              id: item.id,
                              order: item.data.order,
                              kind: item.data.kind,
                              outputs: item.data.outputs,
                              dynamic: item.data.dynamic,
                            },
                            { direction: directionRef.current }
                          );
                    return { id: item.id, x: pos.x, y: pos.y, width: size.width, height: size.height };
                  });
                  const selfRect = allRects.find((r) => r.id === n.id);
                  const baseRect: NodeRect = selfRect
                    ? { ...selfRect, x: n.position.x, y: n.position.y }
                    : { id: n.id, x: n.position.x, y: n.position.y, width: 228, height: 134 };
                  const others = allRects.filter((r) => r.id !== n.id);
                  const snapped = computeSnapPosition(baseRect, others, {
                    zoom,
                    gridEnabled: gridSnap,
                    gridSize: 16,
                  });

                  setSnapGuides(snapped.guides);
                  positionsRef.current[posKey(scope, n.id)] = { x: snapped.x, y: snapped.y };
                  const sp = dragStartPositionsRef.current[n.id];
                  if (sp && (Math.abs(sp.x - snapped.x) > 0.5 || Math.abs(sp.y - snapped.y) > 0.5)) {
                    dragMovedRef.current = true;
                  }
                  setNodes((prev) =>
                    prev.map((item) =>
                      item.id === n.id
                        ? { ...item, position: { x: snapped.x, y: snapped.y } }
                        : item
                    )
                  );
                }}
                onNodeDragStop={(_, n, draggedNodes) => {
                  isDraggingRef.current = false;
                  setSnapGuides([]);
                  const scope = scopePathRef.current;
                  for (const dn of draggedNodes.length > 0 ? draggedNodes : [n]) {
                    const p = positionsRef.current[posKey(scope, dn.id)] ?? dn.position;
                    positionsRef.current[posKey(scope, dn.id)] = {
                      x: Math.round(p.x),
                      y: Math.round(p.y),
                    };
                  }
                  const moved = dragMovedRef.current;
                  if (moved && !dragRoutesClearedRef.current && dragEdgeIdsRef.current.size > 0) {
                    for (const eid of dragEdgeIdsRef.current) {
                      delete edgeRoutesRef.current[posKey(scope, eid)];
                      if (scope.length === 0) delete edgeRoutesRef.current[eid];
                    }
                  }
                  if (!isReadonlyRef.current && moved && dragStartSnapshotRef.current) {
                    historyRecord(dragStartSnapshotRef.current);
                    setLayoutSig(serializeLayoutSignature(positionsRef.current, directionRef.current));
                  }
                  dragStartSnapshotRef.current = null;
                  dragMovedRef.current = false;
                  dragEdgeIdsRef.current = new Set();
                  dragRoutesClearedRef.current = false;
                  refreshLiveEdgeMeta(scope);
                }}
                onNodeMouseEnter={(_, n) => {
                  if (!isDraggingRef.current) setHoveredNodeId(n.id);
                }}
                onNodeMouseLeave={() => {
                  setHoveredNodeId(null);
                }}
                onEdgeMouseEnter={(_, edge) => {
                  if (!isDraggingRef.current) setHoveredEdgeId(edge.id);
                }}
                onEdgeMouseLeave={() => {
                  setHoveredEdgeId(null);
                }}
                onMove={(_, viewport: Viewport) => {
                  setZoomPercent(Math.round(viewport.zoom * 100));
                }}
                onMoveEnd={(_, viewport: Viewport) => {
                  setZoomPercent(Math.round(viewport.zoom * 100));
                }}
                onEdgeClick={(_, edge) => {
                  selectEdge(edge.id);
                }}
                onNodeDoubleClick={(_, n) => {
                  if (n.data.kind === "workflow") {
                    enterSubworkflow(n.id);
                  }
                }}
                onNodeContextMenu={(e, n) => {
                  selectSingleNode(n.id);
                  const isControl = n.data.kind === "start" || n.data.kind === "end";
                  const isSubflow = n.data.kind === "workflow";
                  attachContextMenu(e, {
                    sections: [
                      {
                        id: "studio:node-primary",
                        items: [
                          {
                            id: "studio:node-enter-subflow",
                            label: t("ctx.enterSubworkflow"),
                            icon: <FolderTree size={13} strokeWidth={1.5} />,
                            hidden: !isSubflow,
                            onSelect: () => enterSubworkflow(n.id),
                          },
                          {
                            id: "studio:node-edit",
                            label: t("ctx.editNode"),
                            icon: <Pencil size={13} strokeWidth={1.5} />,
                            onSelect: () => {
                              selectSingleNode(n.id);
                              setInspectorTab("props");
                            },
                          },
                          {
                            id: "studio:node-copy-id",
                            label: t("ctx.copyNodeId"),
                            icon: <Copy size={13} strokeWidth={1.5} />,
                            onSelect: () => {
                              void copyTextWithFeedback(
                                n.id,
                                t("ctx.copiedId"),
                                t("ctx.copyFailed")
                              );
                            },
                          },
                        ],
                      },
                      {
                        id: "studio:node-danger",
                        items: [
                          {
                            id: "studio:node-delete",
                            label: t("ctx.deleteNode"),
                            icon: <Trash2 size={13} strokeWidth={1.5} />,
                            danger: true,
                            disabled: isCurrentBuiltin || isControl,
                            onSelect: () => deleteNode(n.id),
                          },
                        ],
                      },
                    ],
                  });
                }}
                onEdgeContextMenu={(e, edge) => {
                  selectEdge(edge.id);
                  attachContextMenu(e, {
                    sections: [
                      {
                        id: "studio:edge-primary",
                        items: [
                          {
                            id: "studio:edge-edit",
                            label: t("ctx.editEdge"),
                            icon: <Pencil size={13} strokeWidth={1.5} />,
                            onSelect: () => {
                              selectEdge(edge.id);
                              setInspectorTab("props");
                            },
                          },
                        ],
                      },
                      {
                        id: "studio:edge-danger",
                        items: [
                          {
                            id: "studio:edge-delete",
                            label: t("ctx.deleteEdge"),
                            icon: <Trash2 size={13} strokeWidth={1.5} />,
                            danger: true,
                            disabled: isCurrentBuiltin,
                            onSelect: () => deleteEdge(edge.id),
                          },
                        ],
                      },
                    ],
                  });
                }}
                onPaneContextMenu={(e) => {
                  attachContextMenu(e, {
                    sections: [
                      {
                        id: "studio:pane-create",
                        items: [
                          {
                            id: "studio:pane-back-parent",
                            label: t("ctx.backToParent"),
                            icon: <CornerUpLeft size={13} strokeWidth={1.5} />,
                            hidden: scopePath.length === 0,
                            onSelect: handleBackToParentScope,
                          },
                          {
                            id: "studio:pane-add-task",
                            label: t("ctx.addTaskNode"),
                            icon: <Plus size={13} strokeWidth={1.5} />,
                            disabled: isCurrentBuiltin,
                            onSelect: () => addNode("task"),
                          },
                          {
                            id: "studio:pane-add-subflow",
                            label: t("ctx.addSubworkflow"),
                            icon: <FolderTree size={13} strokeWidth={1.5} />,
                            disabled: isCurrentBuiltin,
                            onSelect: () => addNode("workflow"),
                          },
                        ],
                      },
                      {
                        id: "studio:pane-layout",
                        items: [
                          {
                            id: "studio:pane-auto-layout",
                            label: t("ctx.autoLayout"),
                            icon: <LayoutGrid size={13} strokeWidth={1.5} />,
                            disabled: isCurrentBuiltin,
                            onSelect: autoTopologicalLayout,
                          },
                          {
                            id: "studio:pane-fit-view",
                            label: t("ctx.fitView"),
                            icon: <Maximize2 size={13} strokeWidth={1.5} />,
                            onSelect: () => {
                              rfInstanceRef.current?.fitView({ padding: 0.14, maxZoom: 1.05, duration: 220 });
                            },
                          },
                        ],
                      },
                      {
                        id: "studio:pane-history",
                        items: [
                          {
                            id: "studio:pane-undo",
                            label: t("studio.undo"),
                            icon: <Undo2 size={13} strokeWidth={1.5} />,
                            shortcut: formatShortcut("studioUndo"),
                            disabled: isCurrentBuiltin || !canUndo,
                            onSelect: handleUndo,
                          },
                          {
                            id: "studio:pane-redo",
                            label: t("studio.redo"),
                            icon: <Redo2 size={13} strokeWidth={1.5} />,
                            shortcut: formatShortcut("studioRedo"),
                            disabled: isCurrentBuiltin || !canRedo,
                            onSelect: handleRedo,
                          },
                        ],
                      },
                      {
                        id: "studio:pane-export",
                        items: [
                          {
                            id: "studio:pane-export-png",
                            label: t("ctx.exportPng"),
                            icon: <ImageDown size={13} strokeWidth={1.5} />,
                            disabled: exportingImage,
                            onSelect: () => {
                              void handleExportCanvasImage();
                            },
                          },
                        ],
                      },
                    ],
                  });
                }}
                onPaneClick={() => {
                  setQuickConnect(null);
                  clearSelection();
                }}
                onInit={(instance) => {
                  rfInstanceRef.current = instance;
                  setZoomPercent(Math.round(instance.getZoom() * 100));
                  scheduleFitView(0);
                }}
                fitView
                fitViewOptions={{ padding: 0.2 }}
                minZoom={0.25}
                maxZoom={1.6}
              >
                <Background
                  id="zf-studio-bg-minor"
                  variant={gridSnap ? BackgroundVariant.Lines : BackgroundVariant.Dots}
                  gap={gridSnap ? 16 : 18}
                  size={1.2}
                  lineWidth={gridSnap ? 0.8 : undefined}
                  color={gridSnap ? "var(--zf-border-subtle)" : "var(--zf-border-default)"}
                />
                {gridSnap && (
                  <Background
                    id="zf-studio-bg-major"
                    variant={BackgroundVariant.Lines}
                    gap={80}
                    lineWidth={1}
                    color="var(--zf-border-default)"
                  />
                )}
                <SnapGuidesOverlay guides={snapGuides} />
                <Controls>
                  <ControlButton
                    className="zf-controls-export-btn"
                    title="导出当前画布为 PNG 图片"
                    aria-label="导出当前画布为 PNG 图片"
                    disabled={exportingImage}
                    onClick={() => void handleExportCanvasImage()}
                  >
                    {exportingImage ? (
                      <Loader2 size={12} className="zf-spin" />
                    ) : (
                      <ImageDown size={12} />
                    )}
                  </ControlButton>
                </Controls>
                <MiniMap
                  position="top-right"
                  pannable
                  zoomable
                  style={{ width: 136, height: 86 }}
                  nodeColor={(n) =>
                    n.data?.dynamic
                      ? "var(--zf-dynamic)"
                      : n.data?.kind === "workflow"
                      ? "var(--zf-info)"
                      : "var(--zf-border-strong)"
                  }
                />
              </ReactFlow>

              <CanvasFloatingControls
                direction={direction}
                onChangeDirection={handleChangeDirection}
                interactMode={interactMode}
                onChangeInteractMode={setInteractMode}
                gridSnap={gridSnap}
                onToggleGridSnap={() => setGridSnap((prev) => !prev)}
                zoomPercent={zoomPercent}
                onResetZoom={() => {
                  void rfInstanceRef.current?.zoomTo(1, { duration: 180 });
                }}
                onFitView={() => {
                  rfInstanceRef.current?.fitView({ padding: 0.14, maxZoom: 1.05, duration: 220 });
                }}
                selectedCount={selectedNodeIds.length}
                readOnly={isCurrentBuiltin}
                onAlign={handleAlign}
                onDistribute={handleDistribute}
                showEditTools={!isCurrentBuiltin}
              />

              <QuickConnectMenu
                open={Boolean(quickConnect?.open)}
                screenX={quickConnect?.screenX ?? 0}
                screenY={quickConnect?.screenY ?? 0}
                onCreateTask={() => handleQuickConnectCreate("task")}
                onCreateSubflow={() => handleQuickConnectCreate("workflow")}
                onClose={() => setQuickConnect(null)}
              />

              <StudioCopilotDrawer
                open={copilotOpen}
                currentYaml={yamlText}
                runtimeConfigs={runtimeConfigs}
                sharedSkills={sharedSkills}
                readOnly={isCurrentBuiltin}
                onToggleOpen={setStudioCopilotOpen}
                onClose={() => setStudioCopilotOpen(false)}
                onApplyYaml={(nextYaml, applyMode) => {
                  const nextScope = applyMode === "replace" ? [] : scopePath;
                  const snap = captureSnapshot();
                  layoutReqIdRef.current += 1;
                  if (applyMode === "replace") {
                    positionsRef.current = {};
                    edgeRoutesRef.current = {};
                    setDocSessionKey((n) => n + 1);
                    setScopePath([]);
                    setActiveEntryKey(null);
                    setIsNewDraft(true);
                  }
                  historyRecord(snap);
                  yamlTextRef.current = nextYaml;
                  setYamlText(nextYaml);
                  // 先用同步拓扑布局瞬时落位，拿到 measured 尺寸后自动升级为 ELK 正交布局
                  let parsedNext: StudioWorkflowDoc | null = null;
                  try {
                    const loaded = yaml.load(nextYaml) as StudioWorkflowDoc | null;
                    if (loaded && Array.isArray(loaded.nodes)) parsedNext = loaded;
                  } catch {
                    parsedNext = null;
                  }
                  if (parsedNext) {
                    const container = getScopeContainer(parsedNext, nextScope);
                    if (container) {
                      const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
                        container.nodes,
                        container.edges
                      );
                      const computed = computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges, {});
                      const nextPositions: Record<string, Point> = {
                        ...positionsRef.current,
                      };
                      for (const n of scopeNodes) {
                        if (computed[n.id]) {
                          nextPositions[posKey(nextScope, n.id)] = computed[n.id];
                        }
                      }
                      positionsRef.current = nextPositions;
                      setLayoutSig(serializeLayoutSignature(nextPositions, directionRef.current));
                      syncGraphFromYaml(nextYaml, nextScope, nextPositions, directionRef.current);
                      pendingElkRef.current = {
                        scopePath: nextScope,
                        direction: directionRef.current,
                        markAsBaseline: false,
                      };
                      scheduleFitView(180);
                      return;
                    }
                  }
                  syncGraphFromYaml(nextYaml, nextScope, undefined, directionRef.current);
                  scheduleFitView(180);
                }}
              />
            </div>

            {/* 底部持久静态校验诊断栏 (Problems Panel) */}
            <div className={`zf-studio-problems ${problemsOpen ? "is-open" : ""}`.trim()}>
              <button
                type="button"
                className="zf-studio-problems-bar"
                onClick={() => setProblemsOpen((prev) => !prev)}
              >
                <span className="zf-studio-problems-summary">
                  {errorCount > 0 ? (
                    <Badge variant="err">
                      <AlertCircle size={11} /> {errorCount} 错误
                    </Badge>
                  ) : (
                    <Badge variant="ok">
                      <Check size={11} /> 结构有效
                    </Badge>
                  )}
                  {warnCount > 0 && (
                    <Badge variant="warn">
                      <AlertTriangle size={11} /> {warnCount} 提示
                    </Badge>
                  )}
                </span>
                {problemsOpen ? <ChevronDown size={13} /> : <ChevronUp size={13} />}
              </button>

              {problemsOpen && (
                <div className="zf-studio-problems-list">
                  {diagnostics.length === 0 ? (
                    <div className="zf-studio-problems-empty">无结构错误或警告</div>
                  ) : (
                    diagnostics.map((d) => (
                      <button
                        key={d.id}
                        type="button"
                        className={`zf-studio-problem-item is-${d.severity}`}
                        onClick={() => handleJumpToDiagnostic(d)}
                      >
                        {d.severity === "error" ? (
                          <AlertCircle size={13} style={{ color: "var(--zf-err)", flexShrink: 0 }} />
                        ) : (
                          <AlertTriangle size={13} style={{ color: "var(--zf-warn)", flexShrink: 0 }} />
                        )}
                        <span className="zf-studio-problem-msg">{d.message}</span>
                        {d.nodeId && (
                          <code className="zf-mono zf-studio-id-chip">{d.nodeId}</code>
                        )}
                      </button>
                    ))
                  )}
                </div>
              )}
            </div>
          </Sheet>

          <SheetSplitResizer
            active={resizingInspector}
            ariaLabel="调整属性看板宽度"
            title="拖拽调整属性看板宽度（双击重置）"
            onMouseDown={handleInspectorResizeStart}
            onDoubleClick={() => setInspectorWidth(380)}
          />

          <Sheet
            className="zf-studio-inspector-col"
            ariaLabel="属性看板"
            style={{
              flex: `0 0 ${effectiveInspectorWidth}px`,
              width: effectiveInspectorWidth,
            }}
          >
            <SheetHeader reserveWindowControls className="zf-studio-inspector-header">
              <HorizontalScrollStrip
                className="zf-studio-titlebar-right-strip"
                ariaLabel="属性看板分类"
              >
                <SegmentedControl<"props" | "workflow" | "yaml" | "package">
                  fullWidth
                  size="sm"
                  value={inspectorTab}
                  onChange={setInspectorTab}
                  options={[
                    {
                      value: "props",
                      label: activeEdge ? "连线" : activeNode ? "节点" : "属性",
                      icon: activeEdge ? (
                        <GitBranch size={12} strokeWidth={1.5} />
                      ) : (
                        <SlidersHorizontal size={12} strokeWidth={1.5} />
                      ),
                    },
                    {
                      value: "workflow",
                      label: "流程",
                      icon: <Layers size={12} strokeWidth={1.5} />,
                    },
                    {
                      value: "package",
                      label: "内嵌文件",
                      icon: <Package size={12} strokeWidth={1.5} />,
                    },
                    {
                      value: "yaml",
                      label: "YAML",
                      icon: <Code2 size={12} strokeWidth={1.5} />,
                    },
                  ]}
                />
              </HorizontalScrollStrip>
            </SheetHeader>
            <PanelBody>
              {inspectorTab === "props" ? (
                activeEdge && activeScope ? (
                  <EdgeInspectorPanel
                    edge={activeEdge}
                    scopeNodes={activeScope.nodes}
                    readOnly={isCurrentBuiltin}
                    onMutateEdge={mutateSelectedEdge}
                    onDeleteEdge={deleteEdge}
                  />
                ) : activeNode && activeScope ? (
                  <NodeInspectorPanel
                    node={activeNode}
                    scopeNodes={activeScope.nodes}
                    scopeEdges={activeScope.edges}
                    allArtifactRefs={allArtifactRefs}
                    workflowInputKeys={workflowInputKeys}
                    agents={agents}
                    runtimeConfigs={runtimeConfigs}
                    sharedSkills={sharedSkills}
                    activeWorkspaceId={activeWorkspaceId}
                    pluginInspectorSlots={pluginInspectorSlots}
                    readOnly={isCurrentBuiltin}
                    onMutateNode={mutateSelectedNode}
                    onRenameNode={renameNode}
                    onDeleteNode={deleteNode}
                    onEnterSubworkflow={enterSubworkflow}
                    onEditAgent={(ag, mode) =>
                      setAgentDrawer({
                        open: true,
                        mode,
                        agent: ag,
                        bindToSelectedNode: !isCurrentBuiltin,
                      })
                    }
                  />
                ) : (
                  <EmptyState
                    icon={<SlidersHorizontal size={16} strokeWidth={1.6} />}
                    title="未选中节点或连线"
                    description="在画布中点选节点或连线以编辑属性"
                    action={
                      <Button
                        variant="secondary"
                        size="xs"
                        onClick={() => setInspectorTab("workflow")}
                      >
                        <Layers size={14} strokeWidth={1.6} /> 流程属性
                      </Button>
                    }
                  />
                )
              ) : inspectorTab === "workflow" ? (
                doc ? (
                  <WorkflowInspectorPanel
                    doc={doc}
                    docSessionKey={docSessionKey}
                    agents={agents}
                    runtimeConfigs={runtimeConfigs}
                    sharedSkills={sharedSkills}
                    sharedMcps={sharedMcps}
                    isBuiltinWorkflow={isCurrentBuiltin}
                    readOnly={isCurrentBuiltin}
                    pluginLabel={currentPluginLabel}
                    onRequestFork={() => {
                      if (doc) openRenamePublishModal(doc);
                    }}
                    onUpdateDoc={updateDoc}
                  />
                ) : (
                  <EmptyState
                    icon={<Layers size={18} />}
                    title="YAML 语法错误"
                    description="请切换到 YAML 页签修复语法后再返回可视化编辑。"
                  />
                )
              ) : inspectorTab === "package" ? (
                <PackageAssetsPane
                  activeEntryKey={activeEntryKey}
                  isBuiltinCurrent={isCurrentBuiltin}
                  onRequestForkBuiltin={() => {
                    if (doc) openRenamePublishModal(doc);
                  }}
                  onWorkflowYamlUpdated={(nextYaml) => {
                    commitYamlWithHistory(nextYaml);
                    setBaselineYaml(nextYaml);
                  }}
                  onPackageRepacked={onPublished}
                />
              ) : (
                <div className="zf-studio-yaml-pane">
                  <div className="zf-studio-yaml-hint-bar">
                    <span>
                      {isCurrentBuiltin
                        ? "当前为资产插件只读工作流，YAML 不可直接修改；请派生为自定义副本后编辑。"
                        : "支持节点级 prompt_brief / model / skills 就地覆写，与画布双向无损同步。"}
                    </span>
                    <Button
                      variant="ghost"
                      size="xs"
                      disabled={isCurrentBuiltin}
                      onClick={handleFormatAndCleanYaml}
                    >
                      <AlignLeft size={12} /> 格式化
                    </Button>
                  </div>
                  <Textarea
                    className="zf-mono zf-studio-yaml-editor"
                    readOnly={isCurrentBuiltin}
                    value={yamlText}
                    onChange={(e) => {
                      if (!isCurrentBuiltin) {
                        commitYamlWithHistory(e.target.value, 600);
                      }
                    }}
                  />
                </div>
              )}
            </PanelBody>
          </Sheet>
        </div>

        {/* 新建工作流 Modal */}
        <Modal
          open={newCanvasOpen}
          onClose={() => setNewCanvasOpen(false)}
          title="新建工作流"
          footer={
            <>
              <Button variant="ghost" onClick={() => setNewCanvasOpen(false)}>
                取消
              </Button>
              <Button
                variant="primary"
                disabled={!newWfIdValid}
                onClick={handleCreateNewCanvas}
              >
                创建
              </Button>
            </>
          }
        >
          <Field label="工作流名称">
            <Input
              autoFocus
              value={newWfName}
              placeholder="新建工作流"
              onChange={(e) => setNewWfName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
              }}
            />
          </Field>
          <div className="zf-form-grid-2">
            <Field
              label="工作流 ID"
              hint={
                newWfIdBuiltin
                  ? "该 ID 为市场内置工作流保留，请使用其他 ID"
                  : !newWfIdValid
                  ? "小写字母开头，仅含小写字母/数字/-/_"
                  : undefined
              }
            >
              <Input
                className="zf-mono"
                value={newWfId}
                placeholder="new-workflow"
                onChange={(e) => setNewWfId(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
                }}
              />
            </Field>
            <Field label="版本">
              <Input
                className="zf-mono"
                value={newWfVersion}
                placeholder="1.0.0"
                onChange={(e) => setNewWfVersion(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && newWfIdValid) handleCreateNewCanvas();
                }}
              />
            </Field>
          </div>
          <Field label="初始结构">
            <SegmentedControl<"blank" | "single">
              fullWidth
              value={newWfPreset}
              onChange={setNewWfPreset}
              options={[
                { value: "blank", label: "空白（开始 → 结束）" },
                { value: "single", label: "单节点（开始 → 任务 → 结束）" },
              ]}
            />
          </Field>
        </Modal>

        {/* 内置工作流重命名并发布 Modal */}
        <Modal
          open={renamePublishOpen}
          onClose={() => {
            if (!publishing) {
              setRenamePublishOpen(false);
              renameAfterPublishRef.current = null;
            }
          }}
          title="资产插件工作流为只读 · 请派生为自定义副本"
          footer={
            <>
              <Button
                variant="ghost"
                disabled={publishing}
                onClick={() => {
                  setRenamePublishOpen(false);
                  renameAfterPublishRef.current = null;
                }}
              >
                取消
              </Button>
              <Button
                variant="primary"
                disabled={publishing || !renameWfIdValid || !isRenameTargetOnline}
                onClick={() => void handleConfirmRenamePublish()}
              >
                <Upload size={13} />
                {publishing ? "发布中..." : "派生并发布"}
              </Button>
            </>
          }
        >
          <div className="zf-studio-builtin-notice">
            <Lock size={15} className="zf-studio-builtin-notice-icon" />
            <span>
              资产插件工作流 <strong>{renameSourceLabel}</strong>{" "}
              为只读不可直接编辑。请填写新的名称与工作流 ID（不含命名空间分隔符 <code className="zf-inline-code">:</code>），将其派生为自定义工作流发布到资产集市。
            </span>
          </div>

          <Field label="新工作流名称">
            <Input
              autoFocus
              value={renameWfName}
              placeholder="例如：标准工程研发交付流 (自定义)"
              onChange={(e) => setRenameWfName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                  void handleConfirmRenamePublish();
                }
              }}
            />
          </Field>

          <div className="zf-form-grid-2">
            <Field
              label="新工作流 ID"
              hint={
                renameWfIdBuiltin
                  ? "不可使用市场内置工作流 ID，请重命名"
                  : !renameWfIdValid
                  ? "小写字母开头，仅含小写字母/数字/-/_"
                  : renameWillOverwriteCustom
                  ? "市场已存在同 ID 与版本的自定义工作流，发布将覆盖该自定义版本"
                  : undefined
              }
            >
              <Input
                className="zf-mono"
                value={renameWfId}
                placeholder="my-custom-workflow"
                onChange={(e) => setRenameWfId(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                    void handleConfirmRenamePublish();
                  }
                }}
              />
            </Field>
            <Field label="版本">
              <Input
                className="zf-mono"
                value={renameWfVersion}
                placeholder="1.0.0"
                onChange={(e) => setRenameWfVersion(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                    void handleConfirmRenamePublish();
                  }
                }}
              />
            </Field>
          </div>
          {hasRemoteHosts && (
            <Field
              label="目标主机"
              hint={
                !isRenameTargetOnline
                  ? "目标远端主机当前离线，请重新连接或切换至其他在线主机"
                  : renameTargetHostId !== LOCAL_HOST_ID
                    ? "发布到远端主机不会保存本机草稿，也不影响未保存离开提示"
                    : undefined
              }
            >
              <Select
                value={renameTargetHostId}
                onValueChange={setRenameTargetHostId}
                options={targetHostSelectOptions}
              />
            </Field>
          )}
        </Modal>

        {/* 选择目标主机发布工作流 Modal */}
        <Modal
          open={publishTargetModalOpen}
          onClose={() => {
            if (!publishing) setPublishTargetModalOpen(false);
          }}
          title={`发布工作流 · ${doc?.name || doc?.id || "当前工作流"}`}
          subtitle="将当前工作流与画布布局校验后发布至所选主机"
          size="md"
          footer={
            <>
              <Button
                variant="ghost"
                disabled={publishing}
                onClick={() => setPublishTargetModalOpen(false)}
              >
                取消
              </Button>
              <Button
                variant="primary"
                disabled={publishing || !isPublishTargetOnline}
                onClick={() => void handleConfirmPublishToHost()}
              >
                <Upload size={13} strokeWidth={1.5} />
                {publishing ? "发布中…" : "确认发布"}
              </Button>
            </>
          }
        >
          <Field
            label="目标主机"
            hint={
              !isPublishTargetOnline
                ? "目标远端主机当前离线，请先重新连接或切换主机"
                : publishTargetHostId === LOCAL_HOST_ID
                  ? "发布至本机资产中心并更新当前画布基线"
                  : "发布至所选在线远端主机（不会覆盖本机未发布基线；含明文凭据将被拦截）"
            }
          >
            <Select
              value={publishTargetHostId}
              onValueChange={setPublishTargetHostId}
              options={targetHostSelectOptions}
            />
          </Field>
        </Modal>

        {/* 未发布修改离开确认 Modal */}
        <Modal
          open={pendingLeave !== null}
          onClose={() => {
            if (!publishing) setPendingLeave(null);
          }}
          title="当前工作流有未发布的修改"
          footer={
            <>
              <Button
                variant="ghost"
                disabled={publishing}
                onClick={() => setPendingLeave(null)}
              >
                取消
              </Button>
              <Button
                variant="danger"
                disabled={publishing}
                onClick={handleConfirmDiscardAndLeave}
              >
                {pendingLeave?.kind === "close" ? "不发布，直接关闭" : "不发布，直接离开"}
              </Button>
              <Button
                variant="primary"
                disabled={publishing}
                onClick={() => void handleConfirmPublishAndLeave()}
              >
                <Upload size={13} />
                {publishing
                  ? "发布中..."
                  : isCurrentBuiltin
                  ? pendingLeave?.kind === "close"
                    ? "重命名发布并关闭"
                    : "重命名发布并离开"
                  : pendingLeave?.kind === "close"
                  ? "发布并关闭"
                  : "发布并离开"}
              </Button>
            </>
          }
        >
          <div className="zf-studio-leave-notice">
            <AlertTriangle size={18} className="zf-studio-leave-icon" />
            <div className="zf-studio-leave-text">
              <div>
                工作流{" "}
                <strong>{doc?.name || doc?.id || "未命名工作流"}</strong>{" "}
                （<code className="zf-inline-code">{doc?.id || "draft"}@{doc?.version || "1.0.0"}</code>）
                存在尚未发布的改动。
              </div>
              <div className="zf-studio-leave-sub">
                {pendingLeave?.kind === "close"
                  ? "关闭应用前是否先将其发布到资产集市？若直接关闭，未发布的改动将会丢失。"
                  : "离开编排器前是否先将其发布？若直接离开，未发布的改动将会丢失。"}
              </div>
            </div>
          </div>
        </Modal>
        {/* 试跑草稿 Modal */}
        <Modal
          open={runModalOpen}
          onClose={() => {
            if (!runningDraft) setRunModalOpen(false);
          }}
          title={`试跑草稿 · ${doc?.name || doc?.id || "当前工作流"}`}
          subtitle="直接以当前画布草稿启动工作流实例，无需先发布到市场"
          size="md"
          footer={
            <>
              <Button variant="ghost" disabled={runningDraft} onClick={() => setRunModalOpen(false)}>
                取消
              </Button>
              <Button
                variant="primary"
                disabled={runningDraft || !runWorkspaceId}
                onClick={() => void handleConfirmQuickRun()}
              >
                <Play size={13} /> {runningDraft ? "启动中..." : "启动并打开画布"}
              </Button>
            </>
          }
        >
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {hasRemoteHosts && (
              <Field
                label="目标主机"
                hint={
                  runReadyRuntimeNames.length > 0
                    ? `就绪运行时（${runReadyRuntimeNames.length}）：${runReadyRuntimeNames.join("、")}`
                    : "目标主机暂无就绪运行时，启动前请确认该主机环境"
                }
              >
                <Select
                  value={runHostId}
                  onValueChange={(next) => {
                    runHostIdRef.current = next;
                    setRunHostId(next);
                    setRunWorkspaceId("");
                  }}
                  options={targetHostSelectOptions}
                />
              </Field>
            )}
            <Field
              label="目标项目"
              hint={
                runWsLoading
                  ? "正在加载目标主机项目…"
                  : runTargetWorkspaces.length === 0
                    ? "该主机暂无项目，请先在左侧添加项目"
                    : undefined
              }
            >
              <Select
                value={runWorkspaceId}
                disabled={runWsLoading || runTargetWorkspaces.length === 0}
                onChange={(e) => setRunWorkspaceId(e.target.value)}
              >
                {runTargetWorkspaces.length === 0 ? (
                  <option value="">暂无可用项目</option>
                ) : (
                  runTargetWorkspaces.map((ws) => (
                    <option key={ws.id} value={ws.id}>
                      {ws.name} ({ws.root_path})
                    </option>
                  ))
                )}
              </Select>
            </Field>
            <FlowLaunchForm
              workflowYaml={yamlText}
              values={runInputs}
              onChangeValues={(next) => {
                setRunInputs(next);
                if (runInvalidKeys.length > 0) setRunInvalidKeys([]);
              }}
              invalidKeys={runInvalidKeys}
              customFlowId={runCustomFlowId}
              onChangeCustomFlowId={setRunCustomFlowId}
              orchestrationMode={runOrchMode}
              onChangeOrchestrationMode={setRunOrchMode}
            />
          </div>
        </Modal>

        {/* 就地侧滑编辑 / 派生 Agent 抽屉 */}
        <InlineAgentDrawer
          open={agentDrawer.open}
          mode={agentDrawer.mode}
          sourceAgent={agentDrawer.agent}
          defaultRoleKind={activeNode && inferNodeKind(activeNode) === "workflow" ? "orchestrator" : "executor"}
          runtimeConfigs={runtimeConfigs}
          sharedSkills={sharedSkills}
          sharedMcps={sharedMcps}
          onClose={() => setAgentDrawer((prev) => ({ ...prev, open: false }))}
          onSaved={(saved, nextAgents) => {
            onAgentsUpdated?.(nextAgents);
            if (agentDrawer.bindToSelectedNode && selectedNodeId) {
              mutateSelectedNode((t) => {
                if (inferNodeKind(t) === "workflow") {
                  t.workflow = t.workflow ?? createDefaultSubWorkflow(t.order || 1);
                  t.workflow.orchestrator = {
                    ...(t.workflow.orchestrator ?? { agent: saved.id }),
                    agent: saved.id,
                  };
                } else {
                  t.agent = saved.id;
                }
              });
            }
          }}
        />
      </div>
    );
  }
);

import {
  forwardRef,
  useCallback,
  useEffect,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  Background,
  BackgroundVariant,
  ControlButton,
  Controls,
  MarkerType,
  MiniMap,
  ReactFlow,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type EdgeChange,
  type Node,
  type NodeChange,
  type ReactFlowInstance,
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
import { api } from "../api";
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
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../components/studio/StudioFlowEdge";
import {
  StudioFlowNode,
  type StudioFlowNodeData,
} from "../components/studio/StudioFlowNode";
import {
  computeStudioLayout,
  type LayoutNodeInput,
  type NodeDimensions,
} from "../components/studio/studioLayout";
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
  posKey,
  resolveAgentProfile,
  rewritePlanSourceRefsRecursive,
  sanitizeWorkflowDoc,
  sanitizeWorkflowYaml,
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
  Textarea,
  HorizontalScrollStrip,
  TitlebarPortal,
  toast,
} from "../components/ui";
import { useTheme } from "../theme/ThemeProvider";
import { exportFlowCanvasImage } from "../utils/canvasImageExport";
import type {
  AgentProfile,
  AssetPluginSummary,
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
  onPublished: () => Promise<void>;
  onAgentsUpdated?: (next: AgentProfile[]) => void;
  onRunWorkflowYaml?: (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string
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
      onPublished,
      onAgentsUpdated,
      onRunWorkflowYaml,
      onDirtyChange,
    },
    ref
  ) {
    const { t } = useI18n();
    const { resolvedMode } = useTheme();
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
    const [nodes, setNodes, onNodesChange] = useNodesState<Node<StudioFlowNodeData>>([]);
    const [edges, setEdges, onEdgesChange] = useEdgesState<Edge<StudioFlowEdgeData>>([]);
    const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
    const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
    const [inspectorTab, setInspectorTab] = useState<"props" | "workflow" | "yaml" | "package">(
      "workflow"
    );
    const [copilotOpen, setCopilotOpen] = useState(false);
    const [exportingImage, setExportingImage] = useState(false);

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
    const [renameSourceLabel, setRenameSourceLabel] = useState("");
    const renameAfterPublishRef = useRef<(() => void) | null>(null);

    // Unsaved Leave Guard Modal state
    const [pendingLeave, setPendingLeave] = useState<{
      onProceed: () => void;
      kind: "navigate" | "close";
    } | null>(null);

    // v4.0 Undo/Redo history, Problems drawer, Quick Run modal, Inline Agent drawer
    const [undoStack, setUndoStack] = useState<string[]>([]);
    const [redoStack, setRedoStack] = useState<string[]>([]);
    const [problemsOpen, setProblemsOpen] = useState(false);
    const [runModalOpen, setRunModalOpen] = useState(false);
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

    const commitYamlWithHistory = useCallback((nextYaml: string) => {
      const prev = yamlTextRef.current;
      if (nextYaml === prev) return;
      setUndoStack((s) => [...s.slice(-49), prev]);
      setRedoStack([]);
      setYamlText(nextYaml);
    }, []);

    const handleUndo = useCallback(() => {
      setUndoStack((prev) => {
        if (prev.length === 0) return prev;
        const target = prev[prev.length - 1];
        setRedoStack((r) => [...r.slice(-49), yamlTextRef.current]);
        setYamlText(target);
        return prev.slice(0, -1);
      });
    }, []);

    const handleRedo = useCallback(() => {
      setRedoStack((prev) => {
        if (prev.length === 0) return prev;
        const target = prev[prev.length - 1];
        setUndoStack((u) => [...u.slice(-49), yamlTextRef.current]);
        setYamlText(target);
        return prev.slice(0, -1);
      });
    }, []);

    const positionsRef = useRef<Record<string, { x: number; y: number }>>({});
    const rfInstanceRef = useRef<ReactFlowInstance<
      Node<StudioFlowNodeData>,
      Edge<StudioFlowEdgeData>
    > | null>(null);
    const selectedNodeIdRef = useRef<string | null>(null);
    const selectedEdgeIdRef = useRef<string | null>(null);
    const nodesRef = useRef<Node<StudioFlowNodeData>[]>([]);
    const autoLoadedInitialRef = useRef(false);
    const isDirtyRef = useRef(false);
    const isReadonlyRef = useRef(false);
    const insertNodeOnEdgeRef = useRef<((edgeId: string) => void) | null>(null);

    selectedNodeIdRef.current = selectedNodeId;
    selectedEdgeIdRef.current = selectedEdgeId;
    nodesRef.current = nodes;

    const isDirty = useMemo(() => {
      if (isNewDraft) return true;
      if (yamlText !== baselineYaml) return true;
      if (baselineLayoutSig && layoutSig && layoutSig !== baselineLayoutSig) return true;
      return false;
    }, [isNewDraft, yamlText, baselineYaml, baselineLayoutSig, layoutSig]);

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
        void rfInstanceRef.current?.fitView({ padding: 0.2, duration });
      });
    }, []);

    const parseDoc = useCallback(
      (raw?: string): StudioWorkflowDoc | null => {
        try {
          const parsed = yaml.load(raw ?? yamlText) as StudioWorkflowDoc | null;
          if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
            return null;
          }
          return parsed;
        } catch {
          return null;
        }
      },
      [yamlText]
    );

    const selectNode = useCallback((nodeId: string) => {
      setSelectedNodeId(nodeId);
      setSelectedEdgeId(null);
      setInspectorTab("props");
    }, []);

    const selectEdge = useCallback((edgeId: string) => {
      setSelectedEdgeId(edgeId);
      setSelectedNodeId(null);
      setInspectorTab("props");
    }, []);

    const clearSelection = useCallback(() => {
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setInspectorTab((prev) => (prev === "props" ? "workflow" : prev));
    }, []);

    const enterSubworkflow = useCallback(
      (nodeId: string) => {
        setScopePath((prev) => [...prev, nodeId]);
        setSelectedNodeId(null);
        setSelectedEdgeId(null);
        scheduleFitView();
      },
      [scheduleFitView]
    );

    const syncGraphFromYaml = useCallback(
      (
        sourceYaml: string,
        activeScope: string[],
        explicitPositions?: Record<string, { x: number; y: number }>
      ) => {
        try {
          const doc = yaml.load(sourceYaml) as StudioWorkflowDoc | null;
          if (!doc || !Array.isArray(doc.nodes)) return;
          const container = getScopeContainer(doc, activeScope);
          if (!container) {
            setScopePath([]);
            return;
          }
          const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
            container.nodes,
            container.edges
          );
          const byId = new Map(scopeNodes.map((n) => [n.id, n]));

          const needsFallback = scopeNodes.some((n) => {
            const pk = posKey(activeScope, n.id);
            return !(
              explicitPositions?.[pk] ??
              explicitPositions?.[n.id] ??
              positionsRef.current[pk]
            );
          });
          const fallbackPos = needsFallback
            ? computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges)
            : {};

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
              onSelectNode: selectNode,
              onEnterSubworkflow: kind === "workflow" ? enterSubworkflow : undefined,
            };

            return { id: n.id, pos, data };
          });

          // Preserve existing React Flow node measurements & drag state so edits never drop clicks
          setNodes((prev) => {
            const prevMap = new Map(prev.map((p) => [p.id, p]));
            return nextNodesData.map(({ id, pos, data }) => {
              const existing = prevMap.get(id);
              const isSelected = id === selectedNodeIdRef.current;
              if (existing) {
                return {
                  ...existing,
                  position: pos,
                  selected: isSelected,
                  data,
                };
              }
              return {
                id,
                type: "studioNode",
                position: pos,
                selected: isSelected,
                data,
              };
            });
          });

          const rfEdges: Edge<StudioFlowEdgeData>[] = scopeEdges
            .filter((e) => byId.has(e.source) && byId.has(e.target))
            .map((e) => {
              const srcNode = byId.get(e.source)!;
              const outPort = (
                srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))
              ).find((p) => p.id === (e.source_output || "next"));
              const tone = outPort?.kind ?? (e.source_output === "error" ? "error" : "next");
              const toneClass = edgeToneClass(tone);
              const isSel = e.id === selectedEdgeIdRef.current;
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
                className: toneClass,
                data: {
                  tone,
                  label: e.label?.trim() ? e.label : undefined,
                  onSelectEdge: selectEdge,
                  onInsertNodeOnEdge: insertNodeOnEdgeRef.current ?? undefined,
                },
                markerEnd: {
                  type: MarkerType.ArrowClosed,
                  color: markerColor,
                  width: 16,
                  height: 16,
                },
              };
            });

          setEdges(rfEdges);
        } catch {
          // Ignore syntax errors while user is actively typing raw YAML
        }
      },
      [agents, enterSubworkflow, selectEdge, selectNode, setEdges, setNodes]
    );

    useEffect(() => {
      syncGraphFromYaml(yamlText, scopePath);
    }, [yamlText, scopePath, syncGraphFromYaml]);

    // Synchronize React Flow visual selection cleanly
    useEffect(() => {
      setNodes((prev) =>
        prev.map((n) =>
          n.selected === (n.id === selectedNodeId)
            ? n
            : { ...n, selected: n.id === selectedNodeId }
        )
      );
    }, [selectedNodeId, setNodes]);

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
            markerEnd: {
              type: MarkerType.ArrowClosed,
              color: markerColor,
              width: 16,
              height: 16,
            },
          };
        })
      );
    }, [selectedEdgeId, setEdges]);

    const doLoadEntry = useCallback(
      async (entryVal: string, silent = false) => {
        if (!entryVal) return;
        const [id, version] = entryVal.split("@");
        try {
          const [loadedYaml, layoutJson] = await Promise.all([
            api.marketGetYaml(id, version),
            api.marketGetLayout(id, version).catch(() => null),
          ]);
          let parsedPos: Record<string, { x: number; y: number }> = {};
          if (layoutJson) {
            try {
              const parsed = JSON.parse(layoutJson) as {
                nodes?: Record<string, { x: number; y: number }>;
              };
              if (parsed.nodes) {
                parsedPos = parsed.nodes;
              }
            } catch {
              // ignore invalid layout json
            }
          }
          positionsRef.current = { ...parsedPos };
          const sig = serializeLayoutSignature(positionsRef.current);
          setActiveEntryKey(entryVal);
          setIsNewDraft(false);
          setDocSessionKey((n) => n + 1);
          setScopePath([]);
          setSelectedNodeId(null);
          setSelectedEdgeId(null);
          setInspectorTab("workflow");
          setYamlText(loadedYaml);
          setBaselineYaml(loadedYaml);
          setUndoStack([]);
          setRedoStack([]);
          setBaselineLayoutSig(sig);
          setLayoutSig(sig);
          syncGraphFromYaml(loadedYaml, [], parsedPos);
          if (!silent) {
            toast.ok(`已载入 ${id}@${version}`);
          }
          scheduleFitView(0);
        } catch (e) {
          toast.err(`载入失败：${String(e)}`);
        }
      },
      [scheduleFitView, syncGraphFromYaml]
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
      positionsRef.current = {};
      setScopePath([]);
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setInspectorTab("workflow");
      setActiveEntryKey(null);
      setIsNewDraft(true);
      setDocSessionKey((n) => n + 1);
      setBaselineLayoutSig("");
      setLayoutSig("");
      setYamlText(initialDraftYaml);
      setBaselineYaml("");
      setUndoStack([]);
      setRedoStack([]);
      syncGraphFromYaml(initialDraftYaml, []);
      scheduleFitView(120);
      onInitialDraftConsumed?.();
    }, [initialDraftYaml, onInitialDraftConsumed, scheduleFitView, syncGraphFromYaml]);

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

    const deleteNode = useCallback(
      (nodeId: string) => {
        updateScope((sn, se) => {
          const target = sn.find((n) => n.id === nodeId);
          if (!target) return { nodes: sn, edges: se };
          const kind = inferNodeKind(target);
          if (kind === "start" || kind === "end") return { nodes: sn, edges: se };
          return {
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
          };
        });
        delete positionsRef.current[posKey(scopePath, nodeId)];
        setSelectedNodeId(null);
        setInspectorTab("workflow");
      },
      [scopePath, updateScope]
    );

    const renameNode = useCallback(
      (oldId: string, newId: string) => {
        const cleanNew = newId.trim();
        if (!cleanNew || cleanNew === oldId || !isValidSlug(cleanNew)) return;
        updateDoc((doc) => {
          applyScopeGraph(doc, scopePath, (sn, se) => {
            if (sn.some((n) => n.id === cleanNew)) return { nodes: sn, edges: se };
            const nextNodes = sn.map((n) => {
              const updated: StudioNodeData = {
                ...n,
                id: n.id === oldId ? cleanNew : n.id,
                depends_on: n.depends_on?.map((d) => (d === oldId ? cleanNew : d)),
                on_failure:
                  n.on_failure?.rework_to === oldId
                    ? { ...n.on_failure, rework_to: cleanNew }
                    : n.on_failure,
              };
              return updated;
            });
            const nextEdges = se.map((e) => ({
              ...e,
              source: e.source === oldId ? cleanNew : e.source,
              target: e.target === oldId ? cleanNew : e.target,
            }));
            return { nodes: nextNodes, edges: nextEdges };
          });
          rewritePlanSourceRefsRecursive(doc.nodes, oldId, cleanNew);
        });
        const oldPk = posKey(scopePath, oldId);
        const newPk = posKey(scopePath, cleanNew);
        if (positionsRef.current[oldPk]) {
          positionsRef.current[newPk] = positionsRef.current[oldPk];
          delete positionsRef.current[oldPk];
        }
        setSelectedNodeId(cleanNew);
      },
      [scopePath, updateDoc]
    );

    const handleNodesChange = useCallback(
      (changes: NodeChange<Node<StudioFlowNodeData>>[]) => {
        let newlySelectedId: string | null = null;
        const removedIds: string[] = [];

        for (const ch of changes) {
          if (ch.type === "position" && ch.position) {
            positionsRef.current[posKey(scopePath, ch.id)] = {
              x: ch.position.x,
              y: ch.position.y,
            };
          } else if (ch.type === "select" && ch.selected) {
            newlySelectedId = ch.id;
          } else if (ch.type === "remove") {
            removedIds.push(ch.id);
          }
        }

        if (newlySelectedId) {
          selectNode(newlySelectedId);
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
      [deleteNode, onNodesChange, scopePath, selectNode]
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
          if (selectedEdgeId && removedIds.includes(selectedEdgeId)) {
            setSelectedEdgeId(null);
          }
          updateScope((sn, se) => ({
            nodes: sn,
            edges: se.filter((e) => !removedIds.includes(e.id)),
          }));
        }
        onEdgesChange(isReadonlyRef.current ? changes.filter((ch) => ch.type !== "remove") : changes);
      },
      [onEdgesChange, selectEdge, selectedEdgeId, updateScope]
    );

    const autoTopologicalLayout = () => {
      const doc = parseDoc();
      if (!doc) return;
      const container = getScopeContainer(doc, scopePath);
      if (!container) return;
      const { nodes: scopeNodes, edges: scopeEdges } = ensureScopeControlNodes(
        container.nodes,
        container.edges
      );

      const measuredSizes: Record<string, NodeDimensions> = {};
      for (const rfNode of nodes) {
        if (rfNode.measured?.width && rfNode.measured?.height) {
          measuredSizes[rfNode.id] = {
            width: rfNode.measured.width,
            height: rfNode.measured.height,
          };
        }
      }

      const computed = computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges, {
        measuredSizes,
      });
      const nextPositions: Record<string, { x: number; y: number }> = {
        ...positionsRef.current,
      };
      for (const n of scopeNodes) {
        if (computed[n.id]) {
          nextPositions[posKey(scopePath, n.id)] = computed[n.id];
        }
      }
      positionsRef.current = nextPositions;
      setLayoutSig(serializeLayoutSignature(nextPositions));
      syncGraphFromYaml(yamlText, scopePath, nextPositions);
      scheduleFitView(260);
    };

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
      positionsRef.current = {};
      setScopePath([]);
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
      setInspectorTab("workflow");
      setActiveEntryKey(null);
      setIsNewDraft(true);
      setDocSessionKey((n) => n + 1);
      setBaselineLayoutSig("");
      setLayoutSig("");
      setYamlText(freshYaml);
      setBaselineYaml("");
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
        positionsRef.current = {};
        setDocSessionKey((n) => n + 1);
        setScopePath([]);
        setSelectedNodeId(null);
        setSelectedEdgeId(null);
        setYamlText(baselineYaml);
        setLayoutSig(baselineLayoutSig);
        toast.info("已还原修改");
      }
    };

    const deleteEdge = (edgeId: string) => {
      updateScope((sn, se) => ({
        nodes: sn,
        edges: se.filter((e) => e.id !== edgeId),
      }));
      setSelectedEdgeId(null);
      setInspectorTab("workflow");
    };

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

    const onConnect = (conn: Connection) => {
      if (isReadonlyRef.current) return;
      if (!conn.source || !conn.target || conn.source === conn.target) return;
      const doc = parseDoc();
      if (!doc) return;
      const container = getScopeContainer(doc, scopePath);
      if (!container) return;
      const { nodes: scopeNodes } = ensureScopeControlNodes(
        container.nodes,
        container.edges
      );
      const srcNode = scopeNodes.find((n) => n.id === conn.source);
      const tgtNode = scopeNodes.find((n) => n.id === conn.target);
      if (!srcNode || !tgtNode) return;
      if (inferNodeKind(srcNode) === "end" || inferNodeKind(tgtNode) === "start") {
        toast.warn("不能从结束节点连出，或连向开始节点");
        return;
      }
      const sourceOutput = conn.sourceHandle || "next";
      updateScope((sn, se) => {
        const dup = se.some(
          (e) =>
            e.source === conn.source &&
            (e.source_output || "next") === sourceOutput &&
            e.target === conn.target
        );
        if (dup) return { nodes: sn, edges: se };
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

    const insertNodeOnEdge = useCallback(
      (edgeId: string) => {
        updateScope((sn, se) => {
          const targetEdge = se.find((e) => e.id === edgeId);
          if (!targetEdge) return { nodes: sn, edges: se };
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

          const srcPos = positionsRef.current[posKey(scopePath, targetEdge.source)];
          const tgtPos = positionsRef.current[posKey(scopePath, targetEdge.target)];
          if (srcPos && tgtPos) {
            positionsRef.current[posKey(scopePath, id)] = {
              x: Math.round((srcPos.x + tgtPos.x) / 2),
              y: Math.round((srcPos.y + tgtPos.y) / 2),
            };
          }

          const nextNodes = [...sn];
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
          const nextEdges = se.filter((e) => e.id !== edgeId).concat([e1, e2]);
          setSelectedNodeId(id);
          setSelectedEdgeId(null);
          setInspectorTab("props");
          return { nodes: nextNodes, edges: nextEdges };
        });
      },
      [scopePath, updateScope]
    );

    insertNodeOnEdgeRef.current = insertNodeOnEdge;

    const addNode = (kind: "task" | "workflow") => {
      updateScope((sn, se) => {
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

        const existingCoords = sn
          .map((n) => positionsRef.current[posKey(scopePath, n.id)])
          .filter((p): p is { x: number; y: number } => Boolean(p));
        if (existingCoords.length > 0) {
          const maxX = Math.max(...existingCoords.map((p) => p.x));
          const minY = Math.min(...existingCoords.map((p) => p.y));
          positionsRef.current[posKey(scopePath, id)] = {
            x: Math.round(maxX + 280),
            y: Math.round(minY + 90),
          };
        }

        const endIdx = sn.findIndex((n) => inferNodeKind(n) === "end");
        const nextNodes = [...sn];
        if (endIdx >= 0) {
          nextNodes.splice(endIdx, 0, newNode);
        } else {
          nextNodes.push(newNode);
        }
        setSelectedNodeId(id);
        setSelectedEdgeId(null);
        setInspectorTab("props");
        return { nodes: nextNodes, edges: se };
      });
    };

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
        successPrefix = "已发布"
      ): Promise<boolean> => {
        setPublishing(true);
        try {
          const res = await api.validateWorkflowYaml(cleanedYaml);
          if (!res.valid) {
            toast.err(`校验失败：${res.error}`);
            return false;
          }

          const layoutObj = {
            schema: "zeroflow-layout/v1",
            nodes: Object.fromEntries(
              Object.entries(positionsRef.current).map(([k, pos]) => [
                k,
                { x: Math.round(pos.x), y: Math.round(pos.y), collapsed: false },
              ])
            ),
          };
          const entry = await api.marketPublishFromYaml(
            cleanedDoc.id,
            cleanedDoc.name || cleanedDoc.id,
            cleanedDoc.version || "1.0.0",
            cleanedDoc.description ?? "",
            ["studio"],
            cleanedYaml,
            JSON.stringify(layoutObj, null, 2)
          );
          const publishedKey = `${entry.id}@${entry.version}`;
          const curSig = serializeLayoutSignature(positionsRef.current);
          setYamlText(cleanedYaml);
          setBaselineYaml(cleanedYaml);
          setBaselineLayoutSig(curSig);
          setLayoutSig(curSig);
          setActiveEntryKey(publishedKey);
          setIsNewDraft(false);
          await onPublished();
          toast.ok(`${successPrefix} ${entry.name} (${publishedKey})`);
          return true;
        } catch (e) {
          toast.err(`发布失败：${String(e)}`);
          return false;
        } finally {
          setPublishing(false);
        }
      },
      [onPublished]
    );

    const openRenamePublishModal = useCallback(
      (sourceDoc: StudioWorkflowDoc, afterSuccess?: () => void) => {
        const suggestion = suggestForkWorkflowIdentity(sourceDoc, marketEntries);
        setRenameWfName(suggestion.name);
        setRenameWfId(suggestion.id);
        setRenameWfVersion(suggestion.version);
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
        const ok = await publishSanitizedDoc(cleaned.doc, cleaned.yaml);
        if (ok) {
          afterSuccess?.();
        }
        return ok;
      },
      [marketEntries, openRenamePublishModal, publishSanitizedDoc, yamlText]
    );

    const handleConfirmRenamePublish = async () => {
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
      const ok = await publishSanitizedDoc(sanitized, nextYaml, "已重命名并发布");
      if (ok) {
        setRenamePublishOpen(false);
        const after = renameAfterPublishRef.current;
        renameAfterPublishRef.current = null;
        after?.();
      }
    };

    // 跨平台快捷键：保存发布 / 撤销 / 重做
    useEffect(() => {
      const onKeyDown = (e: KeyboardEvent) => {
        const tag = (e.target as HTMLElement | null)?.tagName;
        const isTyping = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
        if (matchesShortcut(e, "studioSave")) {
          e.preventDefault();
          void handlePublish();
        } else if (!isTyping && matchesShortcut(e, "studioRedo")) {
          e.preventDefault();
          handleRedo();
        } else if (!isTyping && matchesShortcut(e, "studioUndo")) {
          e.preventDefault();
          handleUndo();
        }
      };
      window.addEventListener("keydown", onKeyDown);
      return () => window.removeEventListener("keydown", onKeyDown);
    }, [handlePublish, handleUndo, handleRedo]);

    const doc = parseDoc();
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

    const handleOpenQuickRun = () => {
      if (workspaces.length === 0) {
        toast.warn("请先在左侧添加至少一个本地或远端项目，再试跑工作流");
        return;
      }
      if (errorCount > 0) {
        setProblemsOpen(true);
        toast.warn(`当前工作流存在 ${errorCount} 处校验错误，请先修复后再试跑`);
        return;
      }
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
          runCustomFlowId.trim() || undefined
        );
        setRunModalOpen(false);
        setRunOrchMode("");
        setRunInvalidKeys([]);
        toast.ok("已启动试跑并打开运行画布");
      } catch (e) {
        toast.err(`启动试跑失败：${String(e)}`);
      } finally {
        setRunningDraft(false);
      }
    };

    const handleJumpToDiagnostic = (diag: StudioDiagnostic) => {
      setScopePath(diag.scopePath);
      if (diag.nodeId) {
        setSelectedNodeId(diag.nodeId);
        setSelectedEdgeId(null);
        setInspectorTab("props");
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
            isReadonlyPluginWorkflowId(doc?.id, marketEntries, pluginIdSet)
        ),
      [activeEntryNs, activeEntryIdOnly, doc?.id, marketEntries, pluginIdSet]
    );
    const currentPluginLabel = activeEntryNs ?? (doc?.id ? splitNamespacedId(doc.id).namespace || doc.id : null);
    isReadonlyRef.current = isCurrentBuiltin;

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
      setScopePath((prev) => prev.slice(0, -1));
      setSelectedNodeId(null);
      setSelectedEdgeId(null);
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
        {/* 顶部两段式融合顶栏：左侧工具栏，右侧属性看板标签栏（宽度实时对齐） */}
        <TitlebarPortal>
          <div className="zf-studio-titlebar-split" data-tauri-drag-region>
            <div className="zf-studio-titlebar-left" data-tauri-drag-region>
              <HorizontalScrollStrip
                className="zf-studio-titlebar-left-strip"
                trackClassName="zf-studio-titlebar-left-track"
                ariaLabel="编排工坊工具栏"
              >
            <div className="zf-view-header zf-studio-toolbar" data-tauri-drag-region>
          <div className="zf-view-actions" style={{ flexWrap: "nowrap" }} data-tauri-drag-region>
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

            <Button variant="secondary" size="sm" onClick={handleRequestNewCanvas}>
              <FilePlus2 size={13} strokeWidth={1.5} /> 新建
            </Button>

            <span className="zf-studio-toolbar-sep" aria-hidden="true" />

            <Button
              variant="ghost"
              size="icon"
              disabled={isCurrentBuiltin || undoStack.length === 0}
              title={`撤销 (${formatShortcut("studioUndo")})`}
              aria-label="撤销"
              onClick={handleUndo}
            >
              <Undo2 size={13} strokeWidth={1.5} />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              disabled={isCurrentBuiltin || redoStack.length === 0}
              title={`重做 (${formatShortcut("studioRedo")})`}
              aria-label="重做"
              onClick={handleRedo}
            >
              <Redo2 size={13} strokeWidth={1.5} />
            </Button>

            <span className="zf-studio-toolbar-sep" aria-hidden="true" />

            <Button
              variant="secondary"
              size="sm"
              disabled={isCurrentBuiltin}
              onClick={() => addNode("task")}
            >
              <Plus size={13} strokeWidth={1.5} /> 节点
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={isCurrentBuiltin}
              onClick={() => addNode("workflow")}
            >
              <FolderTree size={13} strokeWidth={1.5} /> 子流程
            </Button>
            <Button
              variant="secondary"
              size="sm"
              disabled={isCurrentBuiltin}
              onClick={autoTopologicalLayout}
            >
              <LayoutGrid size={13} strokeWidth={1.5} /> 布局
            </Button>
          </div>

          <div className="zf-view-actions" data-tauri-drag-region>
            {isDirty && (activeEntryKey || baselineYaml) && (
              <Button
                variant="ghost"
                size="sm"
                title="还原未发布修改"
                onClick={handleRevertChanges}
              >
                <RotateCcw size={13} strokeWidth={1.5} /> 还原
              </Button>
            )}
            <Button variant="secondary" size="sm" onClick={() => void handleValidate()}>
              <Check size={13} strokeWidth={1.5} /> 校验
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
                  : `发布到资产集市 (${formatShortcut("studioSave")})`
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
          </div>
            </div>
              </HorizontalScrollStrip>
            </div>

            <div
              className="zf-studio-titlebar-right"
              data-tauri-drag-region
              style={{
                flex: `0 0 ${effectiveInspectorWidth}px`,
                width: effectiveInspectorWidth,
              }}
            >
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
                        <GitBranch size={12} />
                      ) : (
                        <SlidersHorizontal size={12} />
                      ),
                    },
                    {
                      value: "workflow",
                      label: "流程",
                      icon: <Layers size={12} />,
                    },
                    {
                      value: "package",
                      label: "内嵌文件",
                      icon: <Package size={12} />,
                    },
                    {
                      value: "yaml",
                      label: "YAML",
                      icon: <Code2 size={12} />,
                    },
                  ]}
                />
              </HorizontalScrollStrip>
            </div>
          </div>
        </TitlebarPortal>

        {/* 主体：画布 + 拖拽分隔条 + 右侧属性检查器（延伸至顶栏） */}
        <div className={`zf-studio-split ${resizingInspector ? "is-resizing" : ""}`.trim()}>
          <div className="zf-studio-canvas-col">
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
                nodeDragThreshold={8}
                nodeClickDistance={8}
                selectNodesOnDrag={!isCurrentBuiltin}
                onNodesChange={handleNodesChange}
                onEdgesChange={handleEdgesChange}
                onConnect={onConnect}
                onNodeClick={(_, n) => {
                  selectNode(n.id);
                }}
                onNodeDragStart={(_, n) => {
                  selectNode(n.id);
                }}
                onNodeDragStop={() => {
                  setLayoutSig(serializeLayoutSignature(positionsRef.current));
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
                  selectNode(n.id);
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
                              selectNode(n.id);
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
                              rfInstanceRef.current?.fitView({ padding: 0.2, duration: 220 });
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
                            disabled: isCurrentBuiltin || undoStack.length === 0,
                            onSelect: handleUndo,
                          },
                          {
                            id: "studio:pane-redo",
                            label: t("studio.redo"),
                            icon: <Redo2 size={13} strokeWidth={1.5} />,
                            shortcut: formatShortcut("studioRedo"),
                            disabled: isCurrentBuiltin || redoStack.length === 0,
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
                onPaneClick={clearSelection}
                onInit={(instance) => {
                  rfInstanceRef.current = instance;
                  scheduleFitView(0);
                }}
                fitView
                fitViewOptions={{ padding: 0.2 }}
                minZoom={0.25}
                maxZoom={1.6}
              >
                <Background
                  variant={BackgroundVariant.Dots}
                  gap={18}
                  size={1.2}
                  color="var(--zf-border-default)"
                />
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

              <StudioCopilotDrawer
                open={copilotOpen}
                currentYaml={yamlText}
                runtimeConfigs={runtimeConfigs}
                sharedSkills={sharedSkills}
                readOnly={isCurrentBuiltin}
                onToggleOpen={setCopilotOpen}
                onClose={() => setCopilotOpen(false)}
                onApplyYaml={(nextYaml, applyMode) => {
                  const nextScope = applyMode === "replace" ? [] : scopePath;
                  if (applyMode === "replace") {
                    positionsRef.current = {};
                    setDocSessionKey((n) => n + 1);
                    setScopePath([]);
                    setActiveEntryKey(null);
                    setIsNewDraft(true);
                  }
                  commitYamlWithHistory(nextYaml);
                  // 直接基于 nextYaml 计算拓扑布局并立即同步画布，避免 setTimeout 读取旧闭包 yamlText 回写覆盖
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
                      const nextPositions: Record<string, { x: number; y: number }> = {
                        ...positionsRef.current,
                      };
                      for (const n of scopeNodes) {
                        if (computed[n.id]) {
                          nextPositions[posKey(nextScope, n.id)] = computed[n.id];
                        }
                      }
                      positionsRef.current = nextPositions;
                      setLayoutSig(serializeLayoutSignature(nextPositions));
                      syncGraphFromYaml(nextYaml, nextScope, nextPositions);
                      scheduleFitView(180);
                      return;
                    }
                  }
                  syncGraphFromYaml(nextYaml, nextScope);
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
          </div>

          <div
            className={`zf-split-resizer ${resizingInspector ? "is-dragging" : ""}`.trim()}
            role="separator"
            aria-orientation="vertical"
            title="拖拽调整属性看板宽度（双击重置）"
            onMouseDown={handleInspectorResizeStart}
            onDoubleClick={() => setInspectorWidth(380)}
          />

          <div
            className="zf-studio-inspector-col"
            style={{
              flex: `0 0 ${effectiveInspectorWidth}px`,
              width: effectiveInspectorWidth,
            }}
          >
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
                        setYamlText(e.target.value);
                      }
                    }}
                  />
                </div>
              )}
            </PanelBody>
          </div>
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
                disabled={publishing || !renameWfIdValid}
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
                if (e.key === "Enter" && renameWfIdValid && !publishing) {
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
                  if (e.key === "Enter" && renameWfIdValid && !publishing) {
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
                  if (e.key === "Enter" && renameWfIdValid && !publishing) {
                    void handleConfirmRenamePublish();
                  }
                }}
              />
            </Field>
          </div>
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
            <Field label="目标项目">
              <Select
                value={runWorkspaceId}
                onChange={(e) => setRunWorkspaceId(e.target.value)}
              >
                {workspaces.map((ws) => (
                  <option key={ws.id} value={ws.id}>
                    {ws.name} ({ws.root_path})
                  </option>
                ))}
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

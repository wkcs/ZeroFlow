import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import {
  ArrowLeft,
  Bot,
  Check,
  Copy,
  Eye,
  FileCode2,
  FileText,
  FolderTree,
  GitCompare,
  Maximize2,
  PanelRightClose,
  PanelRightOpen,
  RotateCcw,
  Square,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import {
  ArtifactPreview,
  ArtifactTypeIcon,
  type ArtifactPreviewMode,
} from "../components/artifacts/ArtifactPreview";
import { ChatComposer } from "../components/chat/ChatComposer";
import { InlineApprovalDock } from "../components/chat/InlineApprovalDock";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import {
  T3MessagesTimeline,
  type UndoAssistantPayload,
} from "../components/chat/T3MessagesTimeline";
import {
  inferToolKind,
  type AgentStreamDeltaPayload,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
import { isSkillReloadCommand } from "../components/chat/composerSlashSearch";
import { FlowTopologyGraph } from "../components/flow/FlowTopologyGraph";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  StatusBadge,
  resolveNodeDisplayStatus,
  toast,
} from "../components/ui";
import type {
  AgentProfile,
  ArtifactVersionRecord,
  ChatAttachmentUpload,
  FlowDetail,
  FlowRecord,
  RuntimeView,
  SharedSkill,
  SlashCommandDescriptor,
  TranscriptItemRecord,
  WorkspaceRecord,
} from "../types";
import { resolveAgentProfile } from "../components/studio/studioModel";

interface Props {
  workspaceId: string;
  flowId: string;
  runtimeConfigs: RuntimeView[];
  agents: AgentProfile[];
  activeWorkspace: WorkspaceRecord | null;
  isVisible?: boolean;
  onOpenApprovals: () => void;
  onOpenSettings?: () => void;
  onFlowForked?: (flow: FlowRecord) => void;
}

const LIVE_TRANSIENT_NODE_STATUSES = new Set([
  "expanding",
  "verifying",
]);

const STOPPABLE_WAITING_STATUSES = new Set([
  "waiting_for_approval",
  "waiting_approval",
  "waiting_plan_approval",
  "waiting_review",
]);

function hasActiveInSubtree(
  rootKey: string,
  d: FlowDetail,
  includeWaiting = false
): boolean {
  const activeSet = new Set(d.active_nodes ?? []);
  if (activeSet.has(rootKey)) return true;
  const prefix = `${rootKey}/`;
  for (const nk of activeSet) {
    if (nk.startsWith(prefix)) return true;
  }
  const byKey = new Map(d.nodes.map((n) => [n.node_key, n]));
  const childrenMap = new Map<string, typeof d.nodes>();
  for (const n of d.nodes) {
    if (n.parent_node_key) {
      const list = childrenMap.get(n.parent_node_key) ?? [];
      list.push(n);
      childrenMap.set(n.parent_node_key, list);
    }
  }
  const visited = new Set<string>();
  const stack = [rootKey];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (visited.has(cur)) continue;
    visited.add(cur);
    if (activeSet.has(cur)) return true;
    const node = byKey.get(cur);
    if (
      node &&
      (LIVE_TRANSIENT_NODE_STATUSES.has(node.status) ||
        (includeWaiting && STOPPABLE_WAITING_STATUSES.has(node.status)))
    ) {
      return true;
    }
    for (const child of childrenMap.get(cur) ?? []) {
      stack.push(child.node_key);
    }
  }
  return false;
}

const RIGHT_PANE_WIDTH_STORAGE_KEY = "zeroflow.flowDetail.rightPaneWidth.v2";
const DEFAULT_RIGHT_PANE_WIDTH = 420;
const MIN_CENTER_PANE_WIDTH = 340;
const MIN_RIGHT_PANE_WIDTH = 280;
const RESIZER_SIZE = 10;

function clamp(val: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(val, min), max);
}

function loadStoredRightPaneWidth(): number {
  try {
    const raw = window.localStorage.getItem(RIGHT_PANE_WIDTH_STORAGE_KEY);
    if (!raw) return DEFAULT_RIGHT_PANE_WIDTH;
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed)
      ? Math.max(MIN_RIGHT_PANE_WIDTH, parsed)
      : DEFAULT_RIGHT_PANE_WIDTH;
  } catch {
    return DEFAULT_RIGHT_PANE_WIDTH;
  }
}

function computeEffectiveRightPaneWidth(
  prefRight: number,
  containerWidth: number
): number {
  if (containerWidth <= 0) return prefRight;
  const avail = Math.max(0, containerWidth - RESIZER_SIZE);
  const maxRight = Math.max(MIN_RIGHT_PANE_WIDTH, avail - MIN_CENTER_PANE_WIDTH);
  return Math.round(clamp(prefRight, MIN_RIGHT_PANE_WIDTH, maxRight));
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function applyDeltaBatchToLiveTurn(
  prev: LiveStreamingTurn | null,
  batch: AgentStreamDeltaPayload[]
): LiveStreamingTurn {
  const first = batch[0];
  let next: LiveStreamingTurn = prev
    ? {
        ...prev,
        tool_calls: prev.tool_calls.map((t) => ({ ...t })),
        child_nodes: prev.child_nodes.map((c) => ({ ...c })),
        work_entries: prev.work_entries.map((w) =>
          w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
        ),
        warnings: [...prev.warnings],
      }
    : {
        runtime_id: first.runtime_id,
        model_id: first.model_id ?? null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: null,
        warnings: [],
      };

  for (const d of batch) {
    if (d.model_id) next.model_id = d.model_id;
    switch (d.role) {
      case "thinking": {
        if (next.thinkingStartedAt == null) {
          next.thinkingStartedAt = Date.now();
        }
        next.thinking += d.content;
        const lastEntry = next.work_entries[next.work_entries.length - 1];
        if (lastEntry && lastEntry.kind === "thinking") {
          lastEntry.content += d.content;
        } else {
          next.work_entries.push({
            kind: "thinking",
            id: `live-th-${Date.now()}-${next.work_entries.length}`,
            content: d.content,
            startedAt: Date.now(),
          });
        }
        next.statusText = null;
        break;
      }
      case "assistant": {
        if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
          next.thinkingDoneAt = Date.now();
        }
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        if (d.content) {
          if (prevEntry && prevEntry.kind === "text") {
            prevEntry.content += d.content;
          } else {
            next.work_entries.push({
              kind: "text",
              id: `live-txt-${Date.now()}-${next.work_entries.length}`,
              content: d.content,
            });
          }
          next.content += d.content;
        }
        next.statusText = null;
        break;
      }
      case "tool_call": {
        const prevEntry = next.work_entries[next.work_entries.length - 1];
        if (prevEntry && prevEntry.kind === "thinking" && prevEntry.doneAt == null) {
          prevEntry.doneAt = Date.now();
        }
        const cid = d.call_id ?? `tc-${Date.now()}-${next.tool_calls.length}`;
        const title = d.tool_name ?? "tool";
        const idx = next.tool_calls.findIndex((t) => t.id === cid);
        const tcObj = {
          id: cid,
          kind: inferToolKind(title),
          title,
          target: d.content || undefined,
          status: "running" as const,
        };
        if (idx >= 0) {
          next.tool_calls[idx] = {
            ...next.tool_calls[idx],
            title,
            target: d.content || next.tool_calls[idx].target,
            status: "running",
          };
        } else {
          next.tool_calls.push(tcObj);
        }
        const wIdx = next.work_entries.findIndex((w) => w.kind === "tool" && w.id === cid);
        if (wIdx >= 0) {
          const existing = next.work_entries[wIdx];
          if (existing.kind === "tool") {
            existing.tool = { ...existing.tool, ...tcObj };
          }
        } else {
          next.work_entries.push({ kind: "tool", id: cid, tool: { ...tcObj } });
        }
        next.statusText = null;
        break;
      }
      case "tool_result": {
        const cid = d.call_id;
        const idx = cid
          ? next.tool_calls.findIndex((t) => t.id === cid)
          : next.tool_calls.length - 1;
        if (idx >= 0) {
          const updatedTool = {
            ...next.tool_calls[idx],
            status: d.is_error ? ("error" as const) : ("done" as const),
            output: d.content || next.tool_calls[idx].output,
          };
          next.tool_calls[idx] = updatedTool;
          const wEntry = [...next.work_entries]
            .reverse()
            .find((w) => w.kind === "tool" && (!cid || w.id === cid));
          if (wEntry && wEntry.kind === "tool") {
            wEntry.tool = { ...updatedTool };
          }
        }
        next.statusText = null;
        break;
      }
      case "child_node": {
        const nodeKey = d.tool_name || d.call_id?.replace(/^node:/, "") || "node";
        const status =
          d.is_error === true ? "error" : d.is_error === false ? "done" : "running";
        const idx = next.child_nodes.findIndex((c) => c.node_key === nodeKey);
        if (idx >= 0) {
          next.child_nodes[idx] = {
            ...next.child_nodes[idx],
            message: d.content,
            status,
            updatedAt: Date.now(),
          };
        } else {
          next.child_nodes.push({
            id: d.call_id ?? `node:${nodeKey}`,
            node_key: nodeKey,
            message: d.content,
            status,
            updatedAt: Date.now(),
          });
        }
        // Attach status onto matching running dispatch/resume/send tool entry so we don't duplicate rows
        const matchingTool = [...next.work_entries].reverse().find(
          (w) =>
            w.kind === "tool" &&
            w.tool.title.toLowerCase().includes("zf_") &&
            (w.tool.target?.includes(nodeKey) || w.tool.status === "running")
        );
        if (matchingTool && matchingTool.kind === "tool") {
          matchingTool.childStatus =
            status === "running" ? "等待子节点返回..." : status === "error" ? "执行失败" : "已返回";
        } else {
          const existingChild = next.work_entries.find(
            (w) => w.kind === "child_node" && w.node_key === nodeKey
          );
          if (existingChild && existingChild.kind === "child_node") {
            existingChild.message = d.content;
            existingChild.status = status;
          } else {
            next.work_entries.push({
              kind: "child_node",
              id: d.call_id ?? `cn:${nodeKey}`,
              node_key: nodeKey,
              message: d.content,
              status,
            });
          }
        }
        next.statusText = null;
        break;
      }
      case "status": {
        if (
          !next.thinking &&
          next.tool_calls.length === 0 &&
          next.child_nodes.length === 0 &&
          !next.content
        ) {
          next.statusText = d.content.trim() || null;
        }
        break;
      }
      case "system": {
        const msg = d.content.trim();
        if (msg) {
          next.warnings.push(msg);
          next.work_entries.push({
            kind: "system",
            id: `live-sys-${Date.now()}-${next.work_entries.length}`,
            content: msg,
            isError: Boolean(d.is_error),
          });
        }
        break;
      }
      default:
        break;
    }
  }
  return next;
}

function isOrchestratorDelta(d: AgentStreamDeltaPayload): boolean {
  return d.channel === "orchestrator" || d.node_key === "_orchestrator";
}

function applyOrchestratorDeltaBatch(
  prev: LiveStreamingTurn | null,
  batch: AgentStreamDeltaPayload[],
  allowCreateFromChildStatus: boolean
): LiveStreamingTurn | null {
  let current = prev;
  let chunk: AgentStreamDeltaPayload[] = [];

  const flushChunk = () => {
    if (chunk.length === 0) return;
    if (
      current === null &&
      !allowCreateFromChildStatus &&
      chunk.every((d) => d.role === "child_node")
    ) {
      chunk = [];
      return;
    }
    current = applyDeltaBatchToLiveTurn(current, chunk);
    chunk = [];
  };

  for (const d of batch) {
    if (d.role === "turn_end") {
      chunk = [];
      current = null;
      continue;
    }
    chunk.push(d);
  }
  flushChunk();
  return current;
}

function applySubagentDeltaBatch(
  prev: Record<string, LiveStreamingTurn>,
  batch: AgentStreamDeltaPayload[]
): Record<string, LiveStreamingTurn> {
  const next = { ...prev };
  for (const d of batch) {
    const nKey = `node:${d.node_key}`;
    if (d.role === "turn_end") {
      delete next[nKey];
      continue;
    }
    next[nKey] = applyDeltaBatchToLiveTurn(next[nKey] ?? null, [d]);
  }
  return next;
}

export function FlowDetailView({
  workspaceId,
  flowId,
  runtimeConfigs,
  agents,
  activeWorkspace,
  isVisible = true,
  onOpenApprovals,
  onOpenSettings,
  onFlowForked,
}: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [topoScopeKey, setTopoScopeKey] = useState<string | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [centerOrchKey, setCenterOrchKey] = useState<string | null>(null);
  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [centerOrchMessages, setCenterOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [optimisticHuman, setOptimisticHuman] = useState<TranscriptItemRecord | null>(null);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);
  const [subMessages, setSubMessages] = useState<TranscriptItemRecord[]>([]);
  const [liveSubTurns, setLiveSubTurns] = useState<Record<string, LiveStreamingTurn>>({});
  const [queuedMessages, setQueuedMessages] = useState<QueuedFollowupItem[]>([]);
  const [restoredDraft, setRestoredDraft] = useState<{
    id: number;
    text: string;
    attachments: ChatAttachment[];
  } | null>(null);
  const [runtimeChoice, setRuntimeChoice] = useState<string>("");
  const [modelChoice, setModelChoice] = useState<string>("");
  const [effortChoice, setEffortChoice] = useState<string>("");
  const [providerCommands, setProviderCommands] = useState<SlashCommandDescriptor[]>([]);
  const [providerCommandsLoading, setProviderCommandsLoading] = useState<boolean>(false);
  const [sharedSkills, setSharedSkills] = useState<SharedSkill[]>([]);
  const [rightOpen, setRightOpen] = useState(true);
  const [rightTab, setRightTab] = useState<"topology" | "subagent" | "artifacts" | "docs">(
    "topology"
  );
  const [docTab, setDocTab] = useState<"readme" | "resume">("readme");
  const [docViewMode, setDocViewMode] = useState<"rendered" | "source">("rendered");
  const [docCopied, setDocCopied] = useState(false);
  const [docModalOpen, setDocModalOpen] = useState(false);
  const [previewTarget, setPreviewTarget] = useState<{
    artifactKey: string;
    version: number;
    mode: ArtifactPreviewMode;
  } | null>(null);
  const [artifactModalOpen, setArtifactModalOpen] = useState(false);
  const [rightPaneWidth, setRightPaneWidth] = useState<number>(() => loadStoredRightPaneWidth());
  const [splitContainerWidth, setSplitContainerWidth] = useState<number>(0);
  const [isResizingRight, setIsResizingRight] = useState<boolean>(false);

  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);
  const rafIdRef = useRef<number | null>(null);
  const loadSeqRef = useRef<number>(0);
  const detailRef = useRef<FlowDetail | null>(null);
  const interruptedByUserRef = useRef(false);
  const prevBusyRef = useRef(false);
  const optimisticAnchorIdRef = useRef<number>(0);
  const sendingChatRef = useRef(false);
  const stoppingRef = useRef(false);

  const cancelPendingDeltaFrame = useCallback(() => {
    if (rafIdRef.current !== null) {
      cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
    rafScheduledRef.current = false;
  }, []);

  const clearOrchestratorLiveState = useCallback(() => {
    if (pendingDeltasRef.current.length > 0) {
      pendingDeltasRef.current = pendingDeltasRef.current.filter(
        (d) => !isOrchestratorDelta(d)
      );
      if (pendingDeltasRef.current.length === 0) {
        cancelPendingDeltaFrame();
      }
    }
    setLiveTurn(null);
  }, [cancelPendingDeltaFrame]);

  const clearAllLiveState = useCallback(() => {
    pendingDeltasRef.current = [];
    cancelPendingDeltaFrame();
    setLiveTurn(null);
    setLiveSubTurns({});
  }, [cancelPendingDeltaFrame]);

  // Persist user-adjusted right pane width
  useEffect(() => {
    try {
      window.localStorage.setItem(RIGHT_PANE_WIDTH_STORAGE_KEY, String(rightPaneWidth));
    } catch {
      // ignore storage quota errors
    }
  }, [rightPaneWidth]);

  // Track 2-pane split container width for responsive clamping
  useEffect(() => {
    const el = splitContainerRef.current;
    if (!el) return;
    const updateWidth = () => {
      const w = el.getBoundingClientRect().width;
      if (w > 0) setSplitContainerWidth(w);
    };
    updateWidth();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) {
          setSplitContainerWidth(entry.contentRect.width);
        }
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [detail?.flow.flow_id]);

  // Reset per-flow UI state & preview modals when switching flows
  useEffect(() => {
    loadSeqRef.current += 1;
    detailRef.current = null;
    sendingChatRef.current = false;
    clearAllLiveState();
    setOptimisticHuman(null);
    setTopoScopeKey(null);
    setSelectedNode(null);
    setCenterOrchKey(null);
    setSubMessages([]);
    setCenterOrchMessages([]);
    setPreviewTarget(null);
    setArtifactModalOpen(false);
    setDocModalOpen(false);
  }, [flowId, clearAllLiveState]);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
    };
  }, []);

  useEffect(() => {
    const enabledConfigs = runtimeConfigs.filter((r) => r.enabled);
    const currentStillValid =
      runtimeChoice && enabledConfigs.some((r) => r.runtime_id === runtimeChoice);
    if (currentStillValid) return;

    if (enabledConfigs.length === 0) {
      if (runtimeChoice) {
        setRuntimeChoice("");
        setModelChoice("");
        setEffortChoice("");
      }
      return;
    }

    const wsRt = activeWorkspace?.default_runtime
      ? enabledConfigs.find((r) => r.runtime_id === activeWorkspace.default_runtime)
      : undefined;

    const chosenRt =
      (wsRt && (wsRt.scan?.models.length ?? 0) > 0 ? wsRt : undefined) ??
      enabledConfigs.find(
        (r) =>
          r.status === "ready" &&
          (r.runtime_id === "claude-code" || r.runtime_id === "codex") &&
          (r.scan?.models.length ?? 0) > 0
      ) ??
      enabledConfigs.find((r) => r.status === "ready" && (r.scan?.models.length ?? 0) > 0) ??
      enabledConfigs.find((r) => (r.scan?.models.length ?? 0) > 0) ??
      enabledConfigs[0];

    if (!chosenRt) return;
    const models = chosenRt.scan?.models ?? [];
    const wsModel =
      activeWorkspace?.default_model &&
      models.some((m) => m.id === activeWorkspace.default_model)
        ? activeWorkspace.default_model
        : null;
    const pickedModel =
      wsModel ??
      chosenRt.default_model ??
      models.find((m) => m.is_default)?.id ??
      models[0]?.id ??
      "";
    const modelObj = models.find((m) => m.id === pickedModel);
    const pickedEffort =
      activeWorkspace?.default_reasoning_effort ??
      chosenRt.default_reasoning_effort ??
      modelObj?.default_reasoning_effort ??
      "";

    setRuntimeChoice(chosenRt.runtime_id);
    setModelChoice(pickedModel);
    setEffortChoice(pickedEffort);
  }, [runtimeChoice, runtimeConfigs, activeWorkspace]);

  const loadRuntimeCommands = useCallback(
    async (rtId: string, forceRefresh = false) => {
      if (!workspaceId || !rtId) {
        setProviderCommands([]);
        return;
      }
      setProviderCommandsLoading(true);
      try {
        const res = await api.probeRuntimeCommands(workspaceId, rtId, forceRefresh);
        setProviderCommands(res.commands ?? []);
      } catch {
        const fallback =
          runtimeConfigs.find((r) => r.runtime_id === rtId)?.scan?.slash_commands ?? [];
        setProviderCommands(fallback);
      } finally {
        setProviderCommandsLoading(false);
      }
    },
    [workspaceId, runtimeConfigs]
  );

  useEffect(() => {
    let cancelled = false;
    void api
      .listSharedSkills()
      .then((skills) => {
        if (!cancelled) setSharedSkills(skills);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [workspaceId]);

  useEffect(() => {
    let cancelled = false;
    if (!workspaceId || !runtimeChoice) {
      setProviderCommands([]);
      return;
    }
    setProviderCommandsLoading(true);
    void api
      .probeRuntimeCommands(workspaceId, runtimeChoice, false)
      .then((res) => {
        if (!cancelled) setProviderCommands(res.commands ?? []);
      })
      .catch(() => {
        if (!cancelled) {
          const fallback =
            runtimeConfigs.find((r) => r.runtime_id === runtimeChoice)?.scan?.slash_commands ?? [];
          setProviderCommands(fallback);
        }
      })
      .finally(() => {
        if (!cancelled) setProviderCommandsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [workspaceId, runtimeChoice, runtimeConfigs]);

  const loadAll = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    const d = await api.getFlowDetail(workspaceId, flowId);
    if (seq !== loadSeqRef.current) return;
    const orch = await api.listTranscripts(flowId, "orchestrator");
    if (seq !== loadSeqRef.current) return;
    detailRef.current = d;
    setDetail(d);
    setSelectedNode((prev) => {
      if (prev && d.nodes.some((n) => n.node_key === prev)) return prev;
      return (
        d.nodes.find((n) => n.kind === "workflow")?.node_key ??
        d.nodes.find((n) => n.kind === "task")?.node_key ??
        d.nodes[0]?.node_key ??
        null
      );
    });
    setCenterOrchKey((prev) =>
      prev && d.nodes.some((n) => n.node_key === prev && n.kind === "workflow") ? prev : null
    );
    setOrchMessages(orch);
    if (!d.orchestrator_busy && !sendingChatRef.current) {
      clearOrchestratorLiveState();
    }
  }, [workspaceId, flowId, clearOrchestratorLiveState]);

  useEffect(() => {
    void loadAll();
    let active = true;
    const cleanups: Array<() => void> = [];
    const registerCleanup = (fn: () => void) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    };

    void subscribeTauriEvent<string>("zeroflow://flow-updated", (fid) => {
      if (active && (fid === flowId || fid === "*")) {
        void loadAll();
      }
    }).then(registerCleanup);

    void subscribeTauriEvent<string>("zeroflow://approval-updated", (fid) => {
      if (active && (fid === flowId || fid === "*")) {
        void loadAll();
      }
    }).then(registerCleanup);

    void subscribeTauriEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (delta) => {
      if (!active || delta.flow_id !== flowId) return;
      pendingDeltasRef.current.push(delta);
      if (!rafScheduledRef.current) {
        rafScheduledRef.current = true;
        rafIdRef.current = requestAnimationFrame(() => {
          rafScheduledRef.current = false;
          rafIdRef.current = null;
          if (!active) return;
          const batch = pendingDeltasRef.current.splice(0);
          if (batch.length === 0) return;

          const orchBatch = batch.filter(isOrchestratorDelta);
          const subBatch = batch.filter((d) => !isOrchestratorDelta(d));

          if (orchBatch.length > 0) {
            const allowChildCreate =
              sendingChatRef.current || Boolean(detailRef.current?.orchestrator_busy);
            setLiveTurn((prev) =>
              applyOrchestratorDeltaBatch(prev, orchBatch, allowChildCreate)
            );
          }

          if (subBatch.length > 0) {
            setLiveSubTurns((prev) => applySubagentDeltaBatch(prev, subBatch));
          }
        });
      }
    }).then(registerCleanup);

    return () => {
      active = false;
      pendingDeltasRef.current = [];
      cancelPendingDeltaFrame();
      for (const fn of cleanups) fn();
    };
  }, [workspaceId, flowId, loadAll, cancelPendingDeltaFrame]);

  useEffect(() => {
    if (!detail) return;
    const activeSet = new Set<string>(
      (detail.active_nodes ?? []).map((nk) => `node:${nk}`)
    );
    const runningSessionSet = new Set<string>();
    for (const s of detail.agent_sessions ?? []) {
      if (s.status === "running" || s.status === "dispatched") {
        runningSessionSet.add(`node:${s.node_key}`);
      }
    }

    let cancelled = false;
    const syncSubTraceAndPrune = async () => {
      if (selectedNode) {
        try {
          const items = await api.listTranscripts(flowId, "subagent", selectedNode);
          if (!cancelled) {
            setSubMessages(items);
          }
        } catch {
          // ignore transient fetch errors
        }
      } else if (!cancelled) {
        setSubMessages([]);
      }
      if (centerOrchKey) {
        try {
          const items = await api.listTranscripts(flowId, "subagent", centerOrchKey);
          if (!cancelled) {
            setCenterOrchMessages(items);
          }
        } catch {
          // ignore transient fetch errors
        }
      } else if (!cancelled) {
        setCenterOrchMessages([]);
      }
      if (cancelled) return;
      const now = Date.now();
      setLiveSubTurns((prev) => {
        let changed = false;
        const next: Record<string, LiveStreamingTurn> = {};
        for (const [k, v] of Object.entries(prev)) {
          const isBooting =
            runningSessionSet.has(k) &&
            v.work_entries.length === 0 &&
            now - v.startedAt < 4000;
          if (activeSet.has(k) || isBooting) {
            next[k] = v;
          } else {
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    };

    void syncSubTraceAndPrune();
    return () => {
      cancelled = true;
    };
  }, [flowId, selectedNode, centerOrchKey, detail]);

  const toAttachmentUploads = (attachments: ChatAttachment[]): ChatAttachmentUpload[] =>
    attachments
      .filter((a) => Boolean(a.dataBase64))
      .map((a) => ({
        id: a.id,
        name: a.name,
        mime: a.mime,
        size: a.size,
        data_base64: a.dataBase64!,
        width: a.width,
        height: a.height,
        thumbnail_data_url: a.thumbnail_data_url,
      }));

  const handleSendChat = useCallback(
    async ({
      text,
      attachments,
      slashCommand,
    }: {
      text: string;
      attachments: ChatAttachment[];
      slashCommand?: string;
    }) => {
      interruptedByUserRef.current = false;
      const cleanMessage = (text || (slashCommand ?? "")).trim();
      const uploads = toAttachmentUploads(attachments);
      optimisticAnchorIdRef.current = orchMessages.reduce(
        (maxId, m) => (m.id > maxId ? m.id : maxId),
        0
      );

      setOptimisticHuman({
        id: -Date.now(),
        flow_id: flowId,
        channel: "orchestrator",
        node_key: null,
        attempt: 1,
        role: "human",
        runtime_id: runtimeChoice || null,
        model_id: modelChoice || null,
        content: cleanMessage,
        metadata_json: JSON.stringify({
          attachments: attachments.map((a) => ({
            id: a.id,
            name: a.name,
            size: a.size,
            mime: a.mime,
            kind: a.kind,
            width: a.width,
            height: a.height,
            thumbnail_data_url: a.thumbnail_data_url,
            previewUrl: a.previewUrl,
            textPreview: a.textPreview,
          })),
          slash_command: slashCommand,
        }),
        created_at: new Date().toISOString(),
      });
      setLiveTurn({
        runtime_id: runtimeChoice || "runtime",
        model_id: modelChoice || null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: null,
        warnings: [],
      });

      sendingChatRef.current = true;
      try {
        await api.chatOrchestrator(
          workspaceId,
          flowId,
          cleanMessage,
          runtimeChoice || undefined,
          modelChoice || undefined,
          effortChoice || undefined,
          uploads
        );
        sendingChatRef.current = false;
        await loadAll();
        if (isSkillReloadCommand(cleanMessage) && runtimeChoice) {
          void loadRuntimeCommands(runtimeChoice, true);
        }
      } catch (e) {
        sendingChatRef.current = false;
        toast.err(String(e));
        try {
          await loadAll();
        } catch {
          clearOrchestratorLiveState();
        }
      } finally {
        sendingChatRef.current = false;
        setOptimisticHuman(null);
        if (!detailRef.current?.orchestrator_busy) {
          clearOrchestratorLiveState();
        }
      }
    },
    [
      workspaceId,
      flowId,
      runtimeChoice,
      modelChoice,
      effortChoice,
      loadAll,
      loadRuntimeCommands,
      orchMessages,
      clearOrchestratorLiveState,
    ]
  );

  // Self-healing reconciliation if streaming state (`liveTurn`) and backend busy snapshot disagree
  useEffect(() => {
    if (sendingChatRef.current || !detail) return;
    const hasStaleLiveTurn = Boolean(liveTurn) && !detail.orchestrator_busy;
    const hasQuietBusyFlag = !liveTurn && Boolean(detail.orchestrator_busy);
    if (!hasStaleLiveTurn && !hasQuietBusyFlag) return;
    const delayMs = hasStaleLiveTurn ? 1200 : 2000;
    const timer = window.setTimeout(() => {
      void loadAll().catch(() => {});
    }, delayMs);
    return () => window.clearTimeout(timer);
  }, [liveTurn, detail, loadAll]);

  const runningChildNodes = useMemo(() => {
    if (!detail) return [];
    const out = new Set<string>();
    for (const nk of detail.active_nodes ?? []) {
      if (nk && nk !== "_orchestrator") {
        out.add(nk);
      }
    }
    return Array.from(out).sort();
  }, [detail]);

  const isOrchestratorTurnBusy =
    Boolean(liveTurn) || Boolean(detail?.orchestrator_busy);
  const isOrchestratorBusy =
    isOrchestratorTurnBusy || runningChildNodes.length > 0;

  // Auto-drain queued follow-up messages when turn completes cleanly (NOT when manually interrupted)
  useEffect(() => {
    const wasBusy = prevBusyRef.current;
    prevBusyRef.current = isOrchestratorBusy;
    if (wasBusy && !isOrchestratorBusy && queuedMessages.length > 0 && !interruptedByUserRef.current) {
      const [nextItem, ...rest] = queuedMessages;
      setQueuedMessages(rest);
      void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
    }
  }, [isOrchestratorBusy, queuedMessages, handleSendChat]);

  const handleInterrupt = async () => {
    if (stoppingRef.current) return;
    stoppingRef.current = true;
    interruptedByUserRef.current = true;
    try {
      const interruptedNodes = await api.interruptOrchestrator(workspaceId, flowId);
      clearAllLiveState();
      toast.info(
        interruptedNodes.length > 0
          ? `已停止编排及子节点：${interruptedNodes.join(", ")}`
          : "已停止当前编排会话"
      );
      await loadAll();
    } catch (e) {
      toast.err(String(e));
    } finally {
      stoppingRef.current = false;
    }
  };

  const hydrateAttachmentsForResend = useCallback(
    async (atts: ChatAttachment[]): Promise<ChatAttachment[]> => {
      if (atts.length === 0) return [];
      const out: ChatAttachment[] = [];
      for (const att of atts) {
        if (att.dataBase64) {
          out.push(att);
          continue;
        }
        if (att.relative_path) {
          try {
            const loaded = await api.getChatAttachment(workspaceId, flowId, att.relative_path);
            if (loaded.encoding === "base64") {
              out.push({
                ...att,
                dataBase64: loaded.content,
                thumbnail_data_url:
                  att.thumbnail_data_url ??
                  (loaded.mime.startsWith("image/")
                    ? `data:${loaded.mime};base64,${loaded.content}`
                    : undefined),
              });
              continue;
            }
            if (loaded.encoding === "utf8") {
              const bytes = new TextEncoder().encode(loaded.content);
              let bin = "";
              for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
              out.push({
                ...att,
                dataBase64: btoa(bin),
                textPreview: loaded.content,
              });
              continue;
            }
          } catch {
            // fallback if original file missing
          }
        }
        if (att.textPreview !== undefined) {
          const bytes = new TextEncoder().encode(att.textPreview);
          let bin = "";
          for (let i = 0; i < bytes.length; i++) bin += String.fromCharCode(bytes[i]);
          out.push({ ...att, dataBase64: btoa(bin) });
        }
      }
      return out;
    },
    [workspaceId, flowId]
  );

  const handleEditHumanTurn = useCallback(
    async (transcriptItemId: number, newText: string, attachments: ChatAttachment[]) => {
      interruptedByUserRef.current = true;
      try {
        const hydrated = await hydrateAttachmentsForResend(attachments);
        await api.revertOrchestratorTurn(workspaceId, flowId, transcriptItemId);
        setQueuedMessages([]);
        await loadAll();
        await handleSendChat({ text: newText, attachments: hydrated });
      } catch (e) {
        toast.err(String(e));
      }
    },
    [workspaceId, flowId, hydrateAttachmentsForResend, loadAll, handleSendChat]
  );

  const handleForkTurn = useCallback(
    async (transcriptItemId: number) => {
      try {
        const forked = await api.forkOrchestratorTurn(workspaceId, flowId, transcriptItemId);
        toast.ok("已从该回复创建独立对话分支");
        onFlowForked?.(forked);
      } catch (e) {
        toast.err(String(e));
      }
    },
    [workspaceId, flowId, onFlowForked]
  );

  const handleUndoAssistantTurn = useCallback(
    async ({ assistantTurnId, nextTurnId, prevHumanTurn }: UndoAssistantPayload) => {
      interruptedByUserRef.current = true;
      try {
        if (nextTurnId !== null) {
          const deleted = await api.revertOrchestratorTurn(workspaceId, flowId, nextTurnId);
          setQueuedMessages([]);
          toast.ok(`已回退到此回复状态（移除后续 ${deleted} 条记录）`);
          await loadAll();
          return;
        }
        if (prevHumanTurn) {
          const hydrated = await hydrateAttachmentsForResend(prevHumanTurn.attachments);
          await api.revertOrchestratorTurn(workspaceId, flowId, prevHumanTurn.id);
          setQueuedMessages([]);
          setRestoredDraft({
            id: Date.now(),
            text: prevHumanTurn.content,
            attachments: hydrated,
          });
          toast.ok("已撤回本轮对话，原消息已放回输入框");
          await loadAll();
          return;
        }
        await api.revertOrchestratorTurn(workspaceId, flowId, assistantTurnId);
        setQueuedMessages([]);
        toast.ok("已撤回该回复");
        await loadAll();
      } catch (e) {
        toast.err(String(e));
      }
    },
    [workspaceId, flowId, hydrateAttachmentsForResend, loadAll]
  );

  const handleMessageLinkCopied = useCallback(() => {
    toast.ok("已复制消息链接");
  }, []);

  const handleQueueMessage = (payload: { text: string; attachments: ChatAttachment[] }) => {
    setQueuedMessages((prev) => [
      ...prev,
      {
        id: `q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        text: payload.text,
        attachments: payload.attachments,
        createdAt: Date.now(),
      },
    ]);
  };

  const handleSteerMessage = async (payload: { text: string; attachments: ChatAttachment[] }) => {
    if (!isOrchestratorTurnBusy) {
      await handleSendChat(payload);
      return;
    }
    const cleanText = payload.text.trim();
    const uploads = toAttachmentUploads(payload.attachments);
    try {
      const delivered = await api.sendOrchestratorFollowup(
        workspaceId,
        flowId,
        cleanText,
        uploads
      );
      if (delivered) {
        await loadAll();
        return;
      }
      handleQueueMessage(payload);
      toast.info("当前 Runtime 暂不支持运行中实时插入，已放入待发送队列");
    } catch (e) {
      handleQueueMessage(payload);
      toast.warn(`实时插入失败（已入队）：${String(e)}`);
    }
  };

  const handlePromoteQueuedToSteer = (item: QueuedFollowupItem) => {
    setQueuedMessages((prev) => prev.filter((q) => q.id !== item.id));
    void handleSteerMessage({ text: item.text, attachments: item.attachments });
  };

  const handleInterruptNode = useCallback(
    (nodeKey: string) => {
      void (async () => {
        try {
          await api.interruptNode(workspaceId, flowId, nodeKey);
          await loadAll();
        } catch (e) {
          toast.err(String(e));
        }
      })();
    },
    [workspaceId, flowId, loadAll]
  );

  const handleExpandDynamicNode = useCallback(
    async (nodeKey: string) => {
      try {
        await api.expandDynamicNode(workspaceId, flowId, nodeKey);
        toast.ok("已触发动态节点展开");
        await loadAll();
      } catch (e) {
        toast.err(String(e));
      }
    },
    [workspaceId, flowId, loadAll]
  );

  const handleUpdateNodeAgent = useCallback(
    async (nodeKey: string, agentId: string | null) => {
      try {
        const updated = await api.updateNodeAgent(workspaceId, flowId, nodeKey, agentId);
        await loadAll();
        const combinedAgents = [...(detail?.package_agents ?? []), ...agents];
        const matched = resolveAgentProfile(combinedAgents, agentId);
        const agentLabel = matched
          ? `${matched.name} (${matched.id})`
          : agentId || "默认执行 Agent";
        toast.ok(`已为节点「${updated.title || nodeKey}」指定 Agent：${agentLabel}`);
      } catch (e) {
        toast.err(String(e));
        throw e;
      }
    },
    [workspaceId, flowId, loadAll, detail?.package_agents, agents]
  );

  const handleExecuteSlash = async (cmd: SlashCommandDef): Promise<boolean> => {
    if (!detail) return false;
    switch (cmd.command) {
      case "/diff": {
        setRightOpen(true);
        setRightTab("artifacts");
        return true;
      }
      default:
        return false;
    }
  };

  const handleClearSession = async () => {
    if (!detail) return;
    try {
      await api.clearOrchestratorSession(workspaceId, flowId);
      setQueuedMessages([]);
      await loadAll();
      toast.ok("已开启新会话，后续消息将使用全新运行时上下文");
    } catch (e) {
      toast.err(String(e));
    }
  };

  const groupedArtifacts = useMemo(() => {
    const artifacts = detail?.artifacts ?? [];
    const byKey = new Map<string, ArtifactVersionRecord[]>();
    for (const a of artifacts) {
      const list = byKey.get(a.artifact_key) ?? [];
      list.push(a);
      byKey.set(a.artifact_key, list);
    }
    return Array.from(byKey.entries()).map(([key, versions]) => {
      const sorted = [...versions].sort((a, b) => b.version - a.version);
      return {
        key,
        latest: sorted[0],
        versions: sorted,
      };
    });
  }, [detail?.artifacts]);

  const activePreviewGroup = useMemo(() => {
    if (!previewTarget) return null;
    return groupedArtifacts.find((g) => g.key === previewTarget.artifactKey) ?? null;
  }, [groupedArtifacts, previewTarget]);

  const activePreviewRecord = useMemo(() => {
    if (!previewTarget || !activePreviewGroup) return null;
    return (
      activePreviewGroup.versions.find((v) => v.version === previewTarget.version) ??
      activePreviewGroup.latest
    );
  }, [activePreviewGroup, previewTarget]);

  const effectiveRightPaneWidth = useMemo(
    () => computeEffectiveRightPaneWidth(rightPaneWidth, splitContainerWidth),
    [rightPaneWidth, splitContainerWidth]
  );

  const handleStartRightResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || e.detail >= 2) return;
      e.preventDefault();
      dragCleanupRef.current?.();

      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      if (measuredWidth <= 0) return;

      const startX = e.clientX;
      const startRight = effectiveRightPaneWidth;
      const avail = Math.max(0, measuredWidth - RESIZER_SIZE);

      setIsResizingRight(true);
      const prevCursor = document.body.style.cursor;
      const prevUserSelect = document.body.style.userSelect;
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onPointerMove = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        const maxRight = Math.max(MIN_RIGHT_PANE_WIDTH, avail - MIN_CENTER_PANE_WIDTH);
        const nextRight = Math.round(clamp(startRight - dx, MIN_RIGHT_PANE_WIDTH, maxRight));
        setRightPaneWidth(nextRight);
      };

      const finish = () => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevUserSelect;
        setIsResizingRight(false);
        dragCleanupRef.current = null;
      };

      dragCleanupRef.current = finish;
      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    },
    [effectiveRightPaneWidth, splitContainerWidth]
  );

  const handleRightResizerKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH);
        return;
      }
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      e.preventDefault();
      const step = e.shiftKey ? 48 : 16;
      const delta = e.key === "ArrowRight" ? step : -step;
      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      const avail = Math.max(0, measuredWidth - RESIZER_SIZE);
      const maxRight =
        avail > 0
          ? Math.max(MIN_RIGHT_PANE_WIDTH, avail - MIN_CENTER_PANE_WIDTH)
          : 900;
      setRightPaneWidth((prev) =>
        Math.round(clamp(prev - delta, MIN_RIGHT_PANE_WIDTH, maxRight))
      );
    },
    [splitContainerWidth]
  );

  const openArtifactPreview = useCallback(
    (
      rec: ArtifactVersionRecord,
      mode: ArtifactPreviewMode = "preview",
      openModal = false
    ) => {
      setPreviewTarget({
        artifactKey: rec.artifact_key,
        version: rec.version,
        mode,
      });
      if (openModal) {
        setArtifactModalOpen(true);
      }
    },
    []
  );

  const handleSelectTraceNode = useCallback((nodeKey: string) => {
    setSelectedNode(nodeKey);
    setRightOpen(true);
    setRightTab("subagent");
  }, []);

  const handleViewWorkflowOrchestrator = useCallback((nodeKey: string) => {
    setSelectedNode(nodeKey);
    setRightOpen(true);
    setRightTab("subagent");
  }, []);

  const displayedOrchMessages = useMemo(() => {
    const persistedHumanArrived = Boolean(
      optimisticHuman &&
        orchMessages.some(
          (m) => m.role === "human" && m.id > optimisticAnchorIdRef.current
        )
    );
    return optimisticHuman && !persistedHumanArrived
      ? [...orchMessages, optimisticHuman]
      : orchMessages;
  }, [orchMessages, optimisticHuman]);

  if (!detail) {
    return (
      <Card padding="lg" style={{ margin: "32px auto", maxWidth: 360 }}>
        <EmptyState title="加载中..." />
      </Card>
    );
  }

  const activeDocTitle = docTab === "readme" ? "README.md" : "RESUME.md";
  const activeDocContent = docTab === "readme" ? detail.readme_md : detail.resume_md;

  const handleCopyDoc = async () => {
    try {
      await navigator.clipboard.writeText(activeDocContent);
      setDocCopied(true);
      window.setTimeout(() => setDocCopied(false), 1500);
    } catch {
      // ignore clipboard errors
    }
  };

  const workflowNodes = detail.nodes.filter((n) => n.kind === "workflow");
  const taskNodes = detail.nodes.filter((n) => n.kind === "task");
  const activeRightSubTurn = selectedNode ? liveSubTurns[`node:${selectedNode}`] ?? null : null;
  const selectedNodeRec = selectedNode
    ? detail.nodes.find((n) => n.node_key === selectedNode) ?? null
    : null;
  const selectedParentWorkflow = selectedNodeRec?.parent_node_key
    ? detail.nodes.find((n) => n.node_key === selectedNodeRec.parent_node_key) ?? null
    : null;
  const selectedHasChildren = Boolean(
    selectedNodeRec &&
      detail.nodes.some((n) => n.parent_node_key === selectedNodeRec.node_key)
  );
  const selectedLatestSession = selectedNode
    ? [...(detail.agent_sessions ?? [])]
        .reverse()
        .find((s) => s.node_key === selectedNode) ?? null
    : null;
  const canStopSelectedNode = Boolean(
    selectedNodeRec &&
      (hasActiveInSubtree(selectedNodeRec.node_key, detail, true) ||
        selectedLatestSession?.status === "waiting_children")
  );
  const selectedNodeDisplayStatus = selectedNodeRec
    ? resolveNodeDisplayStatus(
        selectedNodeRec.status,
        selectedNodeRec.kind,
        (detail.active_nodes ?? []).includes(selectedNodeRec.node_key),
        hasActiveInSubtree(selectedNodeRec.node_key, detail),
        selectedLatestSession?.status ?? null
      )
    : null;

  const centerOrchNode = centerOrchKey
    ? detail.nodes.find((n) => n.node_key === centerOrchKey) ?? null
    : null;
  const centerOrchLiveTurn = centerOrchKey
    ? liveSubTurns[`node:${centerOrchKey}`] ?? null
    : null;
  const centerOrchSession = centerOrchKey
    ? [...(detail.agent_sessions ?? [])]
        .reverse()
        .find((s) => s.node_key === centerOrchKey) ?? null
    : null;
  const centerOrchHasChildren = Boolean(
    centerOrchNode &&
      detail.nodes.some((n) => n.parent_node_key === centerOrchNode.node_key)
  );
  const canStopCenterOrch = Boolean(
    centerOrchNode &&
      (hasActiveInSubtree(centerOrchNode.node_key, detail, true) ||
        centerOrchSession?.status === "waiting_children")
  );
  const centerOrchDisplayStatus = centerOrchNode
    ? resolveNodeDisplayStatus(
        centerOrchNode.status,
        centerOrchNode.kind,
        (detail.active_nodes ?? []).includes(centerOrchNode.node_key),
        hasActiveInSubtree(centerOrchNode.node_key, detail),
        centerOrchSession?.status ?? null
      )
    : null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div
        ref={splitContainerRef}
        className={`zf-flow-detail-split ${rightOpen ? "" : "is-right-collapsed"} ${
          isResizingRight ? "is-resizing" : ""
        }`.trim()}
      >
        {/* 主栏：T3 Code 1:1 编排会话区（支持在总编排与各工作流节点编排 Agent 轨迹间切换） */}
        <Panel className="zf-split-pane zf-split-pane-center">
          <PanelHeader
            title={centerOrchNode ? `编排会话 · ${centerOrchNode.title}` : "编排会话"}
            icon={centerOrchNode ? <FolderTree size={14} /> : <Bot size={14} />}
            actions={
              <div className="zf-orch-scope-switcher">
                {workflowNodes.length > 0 && (
                  <select
                    className="zf-select zf-orch-scope-select"
                    aria-label="切换编排 Agent 会话"
                    value={centerOrchKey ?? ""}
                    onChange={(e) => setCenterOrchKey(e.target.value || null)}
                  >
                    <option value="">总编排 Agent（主流程）</option>
                    {workflowNodes.map((wf) => {
                      const live = hasActiveInSubtree(wf.node_key, detail);
                      return (
                        <option key={wf.node_key} value={wf.node_key}>
                          {live ? "● " : ""}
                          工作流编排 · {wf.title} ({wf.node_key})
                        </option>
                      );
                    })}
                  </select>
                )}
                <Button
                  variant="ghost"
                  size="icon"
                  title={rightOpen ? "收起右侧面板" : "展开右侧面板"}
                  aria-label="切换右侧面板"
                  onClick={() => setRightOpen((prev) => !prev)}
                >
                  {rightOpen ? <PanelRightClose size={15} /> : <PanelRightOpen size={15} />}
                </Button>
              </div>
            }
          />

          {centerOrchNode ? (
            <>
              <div className="zf-suborch-banner">
                <div className="zf-suborch-banner-meta">
                  <Badge variant="info">
                    <FolderTree size={10} /> 工作流编排 Agent
                  </Badge>
                  <code className="zf-inline-code">{centerOrchNode.node_key}</code>
                  <StatusBadge status={centerOrchDisplayStatus ?? centerOrchNode.status} />
                  {centerOrchSession && (
                    <Badge variant="neutral" mono>
                      {centerOrchSession.run_id}
                    </Badge>
                  )}
                  <Badge variant="neutral">Read-Only</Badge>
                </div>
                <div className="zf-suborch-banner-actions">
                  {(centerOrchHasChildren || centerOrchNode.is_dynamic) &&
                    !(
                      rightOpen &&
                      rightTab === "topology" &&
                      topoScopeKey === centerOrchNode.node_key
                    ) && (
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => {
                        setTopoScopeKey(centerOrchNode.node_key);
                        setRightOpen(true);
                        setRightTab("topology");
                      }}
                    >
                      <FolderTree size={11} /> 定位拓扑
                    </Button>
                  )}
                  {canStopCenterOrch && (
                    <Button
                      variant="danger"
                      size="xs"
                      onClick={() => handleInterruptNode(centerOrchNode.node_key)}
                    >
                      <Square size={10} fill="currentColor" /> 停止
                    </Button>
                  )}
                  <Button
                    variant="secondary"
                    size="xs"
                    onClick={() => setCenterOrchKey(null)}
                  >
                    <ArrowLeft size={11} /> 返回总编排
                  </Button>
                </div>
              </div>

              <T3MessagesTimeline
                items={centerOrchMessages}
                liveTurn={centerOrchLiveTurn}
                emptyTitle="该工作流节点的编排 Agent 暂未产生会话轨迹"
                workspaceId={workspaceId}
                flowId={flowId}
                readOnly
              />

              <InlineApprovalDock
                workspaceId={workspaceId}
                approvals={detail.approvals}
                onResolved={loadAll}
                onOpenApprovalCenter={onOpenApprovals}
              />
            </>
          ) : (
            <>
              <T3MessagesTimeline
                items={displayedOrchMessages}
                liveTurn={liveTurn}
                workspaceId={workspaceId}
                flowId={flowId}
                onEditHumanTurn={handleEditHumanTurn}
                onForkTurn={handleForkTurn}
                onUndoAssistantTurn={handleUndoAssistantTurn}
                onMessageLinkCopied={handleMessageLinkCopied}
              />

              <InlineApprovalDock
                workspaceId={workspaceId}
                approvals={detail.approvals}
                onResolved={loadAll}
                onOpenApprovalCenter={onOpenApprovals}
              />

              <ChatComposer
                runtimeConfigs={runtimeConfigs}
                selectedRuntimeId={runtimeChoice}
                selectedModelId={modelChoice}
                selectedEffort={effortChoice}
                providerCommands={providerCommands}
                providerCommandsLoading={providerCommandsLoading}
                onRefreshProviderCommands={() => {
                  if (runtimeChoice) void loadRuntimeCommands(runtimeChoice, true);
                }}
                sharedSkills={sharedSkills}
                onSelectModel={(rtId, mId, defEffort) => {
                  setRuntimeChoice(rtId);
                  setModelChoice(mId);
                  setEffortChoice(defEffort ?? "");
                }}
                onSelectEffort={setEffortChoice}
                onSend={handleSendChat}
                onExecuteSlash={handleExecuteSlash}
                onClearSession={handleClearSession}
                onAttachmentError={(msg) => toast.warn(msg)}
                onOpenRuntimeSettings={onOpenSettings}
                restoredDraft={restoredDraft}
                isBusy={isOrchestratorBusy}
                activeNodes={runningChildNodes}
                queuedMessages={queuedMessages}
                onInterrupt={() => void handleInterrupt()}
                onQueueMessage={handleQueueMessage}
                onSteerMessage={handleSteerMessage}
                onRemoveQueued={(id) =>
                  setQueuedMessages((prev) => prev.filter((q) => q.id !== id))
                }
                onPromoteQueuedToSteer={handlePromoteQueuedToSteer}
              />
            </>
          )}
        </Panel>

        {/* 右栏：拓扑 / 轨迹 / 交付件 / 文档 */}
        {rightOpen && (
          <>
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="调整编排会话与右侧面板宽度"
              aria-valuenow={effectiveRightPaneWidth}
              aria-valuemin={MIN_RIGHT_PANE_WIDTH}
              tabIndex={0}
              title="拖拽调整宽度（双击重置）"
              className={`zf-pane-resizer ${isResizingRight ? "is-dragging" : ""}`.trim()}
              onPointerDown={handleStartRightResize}
              onDoubleClick={() => setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH)}
              onKeyDown={handleRightResizerKeyDown}
            >
              <span className="zf-pane-resizer-line" />
            </div>

            <Panel
              className="zf-split-pane zf-split-pane-right"
              style={{
                flex: `0 0 ${effectiveRightPaneWidth}px`,
                width: effectiveRightPaneWidth,
              }}
            >
              <PanelHeader>
                <SegmentedControl<"topology" | "subagent" | "artifacts" | "docs">
                  fullWidth
                  value={rightTab}
                  onChange={setRightTab}
                  options={[
                    { value: "topology", label: "拓扑", count: detail.nodes.length },
                    { value: "subagent", label: "轨迹" },
                    { value: "artifacts", label: "交付件", count: groupedArtifacts.length },
                    { value: "docs", label: "文档" },
                  ]}
                />
              </PanelHeader>

              <PanelBody
                style={
                  rightTab === "topology"
                    ? { padding: 0, overflow: "hidden" }
                    : rightTab === "subagent" ||
                      rightTab === "docs" ||
                      (rightTab === "artifacts" && activePreviewRecord)
                    ? { overflow: "hidden" }
                    : undefined
                }
              >
                <div
                  style={{
                    display: rightTab === "topology" ? "flex" : "none",
                    flexDirection: "column",
                    flex: 1,
                    minHeight: 0,
                    position: "relative",
                  }}
                >
                  <FlowTopologyGraph
                    flowId={detail.flow.flow_id}
                    flowStatus={detail.flow.status}
                    workflowYaml={detail.flow.workflow_yaml}
                    nodes={detail.nodes}
                    edges={detail.edges}
                    selectedNodeKey={selectedNode}
                    activeNodeKeys={detail.active_nodes}
                    agentSessions={detail.agent_sessions}
                    agents={agents}
                    packageAgents={detail.package_agents ?? []}
                    runtimeConfigs={runtimeConfigs}
                    defaultRuntime={activeWorkspace?.default_runtime ?? null}
                    scopeKey={topoScopeKey}
                    visible={isVisible && rightOpen && rightTab === "topology"}
                    onScopeChange={setTopoScopeKey}
                    onHighlightNode={setSelectedNode}
                    onSelectNode={handleSelectTraceNode}
                    onViewOrchestratorTrace={handleViewWorkflowOrchestrator}
                    onInterruptNode={handleInterruptNode}
                    onExpandDynamicNode={handleExpandDynamicNode}
                    onUpdateNodeAgent={handleUpdateNodeAgent}
                    onOpenSettings={onOpenSettings}
                  />
                </div>

                {rightTab === "subagent" && (
                  <div className="zf-trace-pane">
                    <div className="zf-trace-toolbar">
                      <div className="zf-trace-selector-row">
                        <select
                          className="zf-select zf-trace-node-select"
                          aria-label="选择要查看轨迹的节点或工作流编排 Agent"
                          value={selectedNode ?? ""}
                          onChange={(e) => {
                            if (e.target.value) setSelectedNode(e.target.value);
                          }}
                        >
                          {workflowNodes.length > 0 && (
                            <optgroup label="工作流编排 Agent">
                              {workflowNodes.map((n) => {
                                const live = hasActiveInSubtree(n.node_key, detail);
                                return (
                                  <option key={n.node_key} value={n.node_key}>
                                    {live ? "● " : ""}
                                    [编排] {n.title} ({n.node_key})
                                  </option>
                                );
                              })}
                            </optgroup>
                          )}
                          {taskNodes.length > 0 && (
                            <optgroup label="任务执行节点">
                              {taskNodes.map((n) => {
                                const live =
                                  detail.active_nodes.includes(n.node_key) ||
                                  LIVE_TRANSIENT_NODE_STATUSES.has(n.status);
                                return (
                                  <option key={n.node_key} value={n.node_key}>
                                    {live ? "● " : ""}
                                    {n.title} ({n.node_key})
                                  </option>
                                );
                              })}
                            </optgroup>
                          )}
                          {selectedNodeRec &&
                            selectedNodeRec.kind !== "workflow" &&
                            selectedNodeRec.kind !== "task" && (
                              <optgroup label="控制节点">
                                <option value={selectedNodeRec.node_key}>
                                  {selectedNodeRec.title} ({selectedNodeRec.node_key})
                                </option>
                              </optgroup>
                            )}
                        </select>
                      </div>

                      <div className="zf-trace-meta-row">
                        <div className="zf-trace-meta-left">
                          {selectedNodeRec?.kind === "workflow" ? (
                            <Badge variant="info">
                              <Bot size={10} /> 工作流编排 Agent
                            </Badge>
                          ) : (
                            <code className="zf-inline-code">{selectedNode ?? "-"}</code>
                          )}
                          {selectedNodeRec && (
                            <StatusBadge
                              status={selectedNodeDisplayStatus ?? selectedNodeRec.status}
                            />
                          )}
                          {selectedLatestSession && (
                            <Badge variant="neutral" mono>
                              {selectedLatestSession.run_id}
                            </Badge>
                          )}
                        </div>

                        <div className="zf-trace-meta-right">
                          {selectedParentWorkflow && (
                            <Button
                              variant="ghost"
                              size="xs"
                              title={`查看所属工作流「${selectedParentWorkflow.title}」的编排 Agent 轨迹`}
                              onClick={() => setSelectedNode(selectedParentWorkflow.node_key)}
                            >
                              <Bot size={11} /> 所属编排
                            </Button>
                          )}
                          {selectedNodeRec?.kind === "workflow" && (
                            <Button
                              variant="ghost"
                              size="xs"
                              title="在主栏展开查看该工作流编排 Agent 会话轨迹"
                              onClick={() => setCenterOrchKey(selectedNodeRec.node_key)}
                            >
                              <Maximize2 size={11} /> 主栏查看
                            </Button>
                          )}
                          {selectedNodeRec &&
                            (selectedNodeRec.kind === "workflow" || selectedNodeRec.is_dynamic) &&
                            (selectedHasChildren || selectedNodeRec.is_dynamic) && (
                            <Button
                              variant="ghost"
                              size="xs"
                              title="切换到拓扑标签查看该节点内部拓扑"
                              onClick={() => {
                                setTopoScopeKey(selectedNodeRec.node_key);
                                setRightTab("topology");
                              }}
                            >
                              <FolderTree size={11} /> 内部拓扑
                            </Button>
                          )}
                          {canStopSelectedNode && selectedNode && (
                            <Button
                              variant="danger"
                              size="xs"
                              onClick={() => handleInterruptNode(selectedNode)}
                            >
                              <Square size={10} fill="currentColor" /> 停止
                            </Button>
                          )}
                          <Badge variant="neutral">Read-Only</Badge>
                        </div>
                      </div>
                    </div>

                    <T3MessagesTimeline
                      items={subMessages}
                      liveTurn={activeRightSubTurn}
                      emptyTitle={
                        selectedNodeRec?.kind === "workflow"
                          ? "该工作流节点的编排 Agent 暂无轨迹"
                          : "暂无轨迹"
                      }
                      workspaceId={workspaceId}
                      flowId={flowId}
                      readOnly
                    />
                  </div>
                )}

                {rightTab === "artifacts" && (
                  activePreviewRecord && activePreviewGroup ? (
                    <ArtifactPreview
                      workspaceId={workspaceId}
                      flowId={flowId}
                      artifact={activePreviewRecord}
                      allVersions={activePreviewGroup.versions}
                      onSelectVersion={(rec) =>
                        setPreviewTarget((prev) => ({
                          artifactKey: rec.artifact_key,
                          version: rec.version,
                          mode: prev?.mode ?? "preview",
                        }))
                      }
                      initialMode={previewTarget?.mode ?? "preview"}
                      onBack={() => setPreviewTarget(null)}
                      onExpand={() => setArtifactModalOpen(true)}
                    />
                  ) : groupedArtifacts.length === 0 ? (
                    <EmptyState icon={<FileCode2 size={16} />} title="暂无交付件" />
                  ) : (
                    groupedArtifacts.map(({ latest: a, versions }) => (
                      <Card
                        key={`${a.artifact_key}@${a.version}`}
                        variant="interactive"
                        padding="sm"
                        style={{ display: "flex", flexDirection: "column", gap: 6 }}
                        onClick={() => openArtifactPreview(a, "preview")}
                      >
                        <div
                          style={{
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            gap: 6,
                          }}
                        >
                          <strong
                            className="zf-mono"
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 5,
                              minWidth: 0,
                              overflow: "hidden",
                            }}
                            title={a.artifact_key}
                          >
                            <ArtifactTypeIcon
                              artifactType={a.artifact_type}
                              mime={a.mime}
                              size={13}
                            />
                            <span className="zf-truncate">{a.artifact_key}</span>
                            <span style={{ color: "var(--zf-text-muted)", fontWeight: 400 }}>
                              v{a.version}
                            </span>
                          </strong>
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 4, flexShrink: 0 }}>
                            {versions.length > 1 && (
                              <Badge variant="neutral" mono>
                                {versions.length} 版
                              </Badge>
                            )}
                            <Badge variant={a.artifact_type === "code" ? "accent" : "neutral"}>
                              {a.artifact_type}
                            </Badge>
                          </div>
                        </div>
                        <div
                          className="zf-mono zf-truncate"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                          title={a.relative_path}
                        >
                          {a.relative_path} · {formatBytes(a.size_bytes)}
                        </div>
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 6,
                          }}
                          onClick={(e) => e.stopPropagation()}
                        >
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                            <Button
                              variant="secondary"
                              size="xs"
                              onClick={() => openArtifactPreview(a, "preview")}
                            >
                              <Eye size={12} /> 预览
                            </Button>
                            {a.artifact_type !== "binary" && (
                              <Button
                                variant="outline"
                                size="xs"
                                onClick={() => openArtifactPreview(a, "diff")}
                              >
                                <GitCompare size={12} /> Diff
                              </Button>
                            )}
                          </div>
                          <Button
                            variant="ghost"
                            size="xs"
                            title="弹窗放大预览"
                            aria-label={`弹窗预览 ${a.artifact_key}`}
                            onClick={() => openArtifactPreview(a, "preview", true)}
                          >
                            <Maximize2 size={12} />
                          </Button>
                        </div>
                      </Card>
                    ))
                  )
                )}

                {rightTab === "docs" && (
                  <div className="zf-doc-pane">
                    <SegmentedControl<"readme" | "resume">
                      fullWidth
                      value={docTab}
                      onChange={setDocTab}
                      options={[
                        { value: "readme", label: "README.md", icon: <FileText size={12} /> },
                        { value: "resume", label: "RESUME.md", icon: <RotateCcw size={12} /> },
                      ]}
                    />

                    <div className="zf-doc-toolbar">
                      <SegmentedControl<"rendered" | "source">
                        value={docViewMode}
                        onChange={setDocViewMode}
                        options={[
                          { value: "rendered", label: "渲染" },
                          { value: "source", label: "源码" },
                        ]}
                      />
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => void handleCopyDoc()}
                          title="复制文档 Markdown"
                        >
                          {docCopied ? <Check size={12} /> : <Copy size={12} />}
                          {docCopied ? "已复制" : "复制"}
                        </Button>
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => setDocModalOpen(true)}
                          title="放大弹窗阅读"
                          aria-label="放大弹窗阅读文档"
                        >
                          <Maximize2 size={12} />
                        </Button>
                      </div>
                    </div>

                    <div className="zf-doc-scroll">
                      {docViewMode === "rendered" ? (
                        activeDocContent.trim() ? (
                          <div className="zf-doc-surface">
                            <MarkdownContent content={activeDocContent} variant="document" />
                          </div>
                        ) : (
                          <EmptyState icon={<FileText size={16} />} title="暂无文档内容" />
                        )
                      ) : (
                        <CodeBlock
                          title={activeDocTitle}
                          language="markdown"
                          code={activeDocContent || "(空文档)"}
                        />
                      )}
                    </div>
                  </div>
                )}
              </PanelBody>
            </Panel>
          </>
        )}
      </div>

      {/* 交付件弹窗放大预览 */}
      <Modal
        open={artifactModalOpen && Boolean(activePreviewRecord)}
        onClose={() => setArtifactModalOpen(false)}
        title={
          activePreviewRecord
            ? `交付件预览 · ${activePreviewRecord.artifact_key}`
            : "交付件预览"
        }
        subtitle={
          activePreviewRecord
            ? `${activePreviewRecord.relative_path} · v${activePreviewRecord.version} · ${formatBytes(activePreviewRecord.size_bytes)}`
            : undefined
        }
        size="xl"
      >
        {activePreviewRecord && activePreviewGroup && (
          <ArtifactPreview
            workspaceId={workspaceId}
            flowId={flowId}
            artifact={activePreviewRecord}
            allVersions={activePreviewGroup.versions}
            onSelectVersion={(rec) =>
              setPreviewTarget((prev) => ({
                artifactKey: rec.artifact_key,
                version: rec.version,
                mode: prev?.mode ?? "preview",
              }))
            }
            initialMode={previewTarget?.mode ?? "preview"}
            expanded
          />
        )}
      </Modal>

      {/* 文档弹窗放大阅读 */}
      <Modal
        open={docModalOpen}
        onClose={() => setDocModalOpen(false)}
        title={activeDocTitle}
        subtitle={`${detail.flow.workflow_name} · ${detail.flow.flow_id}`}
        size="xl"
      >
        <div className="zf-doc-modal-body">
          <div className="zf-doc-toolbar">
            <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <SegmentedControl<"readme" | "resume">
                value={docTab}
                onChange={setDocTab}
                options={[
                  { value: "readme", label: "README.md" },
                  { value: "resume", label: "RESUME.md" },
                ]}
              />
              <SegmentedControl<"rendered" | "source">
                value={docViewMode}
                onChange={setDocViewMode}
                options={[
                  { value: "rendered", label: "渲染" },
                  { value: "source", label: "源码" },
                ]}
              />
            </div>
            <Button variant="ghost" size="xs" onClick={() => void handleCopyDoc()}>
              {docCopied ? <Check size={12} /> : <Copy size={12} />}
              {docCopied ? "已复制" : "复制"}
            </Button>
          </div>

          <div className="zf-doc-modal-scroll">
            {docViewMode === "rendered" ? (
              activeDocContent.trim() ? (
                <div className="zf-doc-surface is-modal">
                  <MarkdownContent content={activeDocContent} variant="document" />
                </div>
              ) : (
                <EmptyState icon={<FileText size={16} />} title="暂无文档内容" />
              )
            ) : (
              <CodeBlock
                title={activeDocTitle}
                language="markdown"
                code={activeDocContent || "(空文档)"}
              />
            )}
          </div>
        </div>
      </Modal>
    </div>
  );
}

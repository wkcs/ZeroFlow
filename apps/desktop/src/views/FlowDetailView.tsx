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
  Archive,
  ArchiveRestore,
  ArrowLeft,
  Bot,
  Check,
  Copy,
  Eye,
  FileCode2,
  FileText,
  FolderTree,
  GitBranch,
  GitCompare,
  Maximize2,
  PanelRightClose,
  PanelRightOpen,
  RotateCcw,
  ShieldAlert,
  Square,
  Trash2,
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
import { T3MessagesTimeline } from "../components/chat/T3MessagesTimeline";
import {
  inferToolKind,
  type AgentStreamDeltaPayload,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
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
  ToastBanner,
} from "../components/ui";
import type {
  ArtifactVersionRecord,
  FlowDetail,
  RuntimeView,
  TranscriptItemRecord,
  WorkspaceRecord,
} from "../types";

interface Props {
  workspaceId: string;
  flowId: string;
  runtimeConfigs: RuntimeView[];
  activeWorkspace: WorkspaceRecord | null;
  onBack: () => void;
  onOpenApprovals: () => void;
}

const LIVE_SUBAGENT_STATUSES = new Set([
  "running",
  "expanding",
  "verifying",
  "waiting_approval",
  "waiting_for_approval",
  "waiting_review",
  "waiting_plan_approval",
]);

const PANE_WIDTHS_STORAGE_KEY = "zeroflow.flowDetail.paneWidths.v1";
const DEFAULT_LEFT_PANE_WIDTH = 320;
const DEFAULT_RIGHT_PANE_WIDTH = 360;
const MIN_LEFT_PANE_WIDTH = 220;
const MIN_CENTER_PANE_WIDTH = 300;
const MIN_RIGHT_PANE_WIDTH = 240;
const RESIZER_SIZE = 10;

function clamp(val: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(val, min), max);
}

function loadStoredPaneWidths(): { left: number; right: number } {
  try {
    const raw = window.localStorage.getItem(PANE_WIDTHS_STORAGE_KEY);
    if (!raw) return { left: DEFAULT_LEFT_PANE_WIDTH, right: DEFAULT_RIGHT_PANE_WIDTH };
    const parsed = JSON.parse(raw) as { left?: unknown; right?: unknown };
    const left =
      typeof parsed.left === "number" && Number.isFinite(parsed.left)
        ? Math.max(MIN_LEFT_PANE_WIDTH, Math.round(parsed.left))
        : DEFAULT_LEFT_PANE_WIDTH;
    const right =
      typeof parsed.right === "number" && Number.isFinite(parsed.right)
        ? Math.max(MIN_RIGHT_PANE_WIDTH, Math.round(parsed.right))
        : DEFAULT_RIGHT_PANE_WIDTH;
    return { left, right };
  } catch {
    return { left: DEFAULT_LEFT_PANE_WIDTH, right: DEFAULT_RIGHT_PANE_WIDTH };
  }
}

function computeEffectivePaneWidths(
  prefLeft: number,
  prefRight: number,
  containerWidth: number,
  rightOpen: boolean
): { left: number; right: number } {
  if (containerWidth <= 0) {
    return { left: prefLeft, right: prefRight };
  }
  const resizerTotal = rightOpen ? RESIZER_SIZE * 2 : RESIZER_SIZE;
  const avail = Math.max(0, containerWidth - resizerTotal);
  if (!rightOpen) {
    const maxLeft = Math.max(MIN_LEFT_PANE_WIDTH, avail - MIN_CENTER_PANE_WIDTH);
    return {
      left: Math.round(clamp(prefLeft, MIN_LEFT_PANE_WIDTH, maxLeft)),
      right: prefRight,
    };
  }
  const maxSides = Math.max(0, avail - MIN_CENTER_PANE_WIDTH);
  let left = Math.max(MIN_LEFT_PANE_WIDTH, prefLeft);
  let right = Math.max(MIN_RIGHT_PANE_WIDTH, prefRight);
  if (left + right > maxSides) {
    const minTotal = MIN_LEFT_PANE_WIDTH + MIN_RIGHT_PANE_WIDTH;
    if (maxSides <= minTotal) {
      const ratio = MIN_LEFT_PANE_WIDTH / minTotal;
      left = Math.round(maxSides * ratio);
      right = Math.max(0, Math.round(maxSides - left));
    } else {
      const excess = left + right - maxSides;
      const leftSlack = left - MIN_LEFT_PANE_WIDTH;
      const rightSlack = right - MIN_RIGHT_PANE_WIDTH;
      const totalSlack = leftSlack + rightSlack;
      if (totalSlack > 0) {
        const leftCut = excess * (leftSlack / totalSlack);
        const rightCut = excess - leftCut;
        left = Math.round(left - leftCut);
        right = Math.round(right - rightCut);
      }
    }
  }
  return { left, right };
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

export function FlowDetailView({
  workspaceId,
  flowId,
  runtimeConfigs,
  activeWorkspace,
  onBack,
  onOpenApprovals,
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
  const [runtimeChoice, setRuntimeChoice] = useState<string>("");
  const [modelChoice, setModelChoice] = useState<string>("");
  const [effortChoice, setEffortChoice] = useState<string>("");
  const [rightOpen, setRightOpen] = useState(true);
  const [rightTab, setRightTab] = useState<"subagent" | "artifacts" | "docs">("subagent");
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
  const [leftPaneWidth, setLeftPaneWidth] = useState<number>(() => loadStoredPaneWidths().left);
  const [rightPaneWidth, setRightPaneWidth] = useState<number>(() => loadStoredPaneWidths().right);
  const [splitContainerWidth, setSplitContainerWidth] = useState<number>(0);
  const [resizingSide, setResizingSide] = useState<"left" | "right" | null>(null);
  const [busyMsg, setBusyMsg] = useState<string | null>(null);
  const [deleteModalOpen, setDeleteModalOpen] = useState(false);

  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);
  const interruptedByUserRef = useRef(false);
  const prevBusyRef = useRef(false);
  const optimisticAnchorIdRef = useRef<number>(0);
  const sendingChatRef = useRef(false);

  // Persist user-adjusted pane widths
  useEffect(() => {
    try {
      window.localStorage.setItem(
        PANE_WIDTHS_STORAGE_KEY,
        JSON.stringify({ left: leftPaneWidth, right: rightPaneWidth })
      );
    } catch {
      // ignore storage quota errors
    }
  }, [leftPaneWidth, rightPaneWidth]);

  // Track 3-pane split container width for responsive clamping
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
    setTopoScopeKey(null);
    setSelectedNode(null);
    setCenterOrchKey(null);
    setSubMessages([]);
    setCenterOrchMessages([]);
    setLiveSubTurns({});
    setPreviewTarget(null);
    setArtifactModalOpen(false);
    setDocModalOpen(false);
  }, [flowId]);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
    };
  }, []);

  useEffect(() => {
    if (runtimeChoice || runtimeConfigs.length === 0) return;

    const wsRt = activeWorkspace?.default_runtime
      ? runtimeConfigs.find((r) => r.runtime_id === activeWorkspace.default_runtime)
      : undefined;

    const chosenRt =
      (wsRt && wsRt.enabled && (wsRt.scan?.models.length ?? 0) > 0 ? wsRt : undefined) ??
      runtimeConfigs.find(
        (r) =>
          r.enabled &&
          r.status === "ready" &&
          (r.runtime_id === "claude-code" || r.runtime_id === "codex") &&
          (r.scan?.models.length ?? 0) > 0
      ) ??
      runtimeConfigs.find(
        (r) => r.enabled && r.status === "ready" && (r.scan?.models.length ?? 0) > 0
      ) ??
      runtimeConfigs.find((r) => r.enabled && (r.scan?.models.length ?? 0) > 0) ??
      runtimeConfigs[0];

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

  const loadAll = useCallback(async () => {
    const d = await api.getFlowDetail(workspaceId, flowId);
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
    const orch = await api.listTranscripts(flowId, "orchestrator");
    setOrchMessages(orch);
    if (!d.orchestrator_busy && !sendingChatRef.current) {
      setLiveTurn(null);
    }
  }, [workspaceId, flowId]);

  useEffect(() => {
    void loadAll();
    let active = true;
    const cleanups: Array<() => void> = [];
    void subscribeTauriEvent<string>("zeroflow://flow-updated", (fid) => {
      if (active && fid === flowId) {
        void loadAll();
      }
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<string>("zeroflow://approval-updated", (fid) => {
      if (active && fid === flowId) {
        void loadAll();
      }
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (delta) => {
      if (!active || delta.flow_id !== flowId) return;
      pendingDeltasRef.current.push(delta);
      if (!rafScheduledRef.current) {
        rafScheduledRef.current = true;
        requestAnimationFrame(() => {
          rafScheduledRef.current = false;
          const batch = pendingDeltasRef.current.splice(0);
          if (batch.length === 0) return;

          const orchBatch = batch.filter(
            (d) => d.channel === "orchestrator" || d.node_key === "_orchestrator"
          );
          const subBatch = batch.filter(
            (d) => d.channel !== "orchestrator" && d.node_key !== "_orchestrator"
          );

          if (orchBatch.length > 0) {
            setLiveTurn((prev) => applyDeltaBatchToLiveTurn(prev, orchBatch));
          }

          if (subBatch.length > 0) {
            setLiveSubTurns((prev) => {
              const next = { ...prev };
              for (const d of subBatch) {
                const nKey = `node:${d.node_key}`;
                next[nKey] = applyDeltaBatchToLiveTurn(next[nKey] ?? null, [d]);
              }
              return next;
            });
          }
        });
      }
    }).then((fn) => cleanups.push(fn));

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [workspaceId, flowId, loadAll]);

  useEffect(() => {
    if (!detail) return;
    const activeSet = new Set<string>(
      (detail.active_nodes ?? []).map((nk) => `node:${nk}`)
    );
    const dispatchedSet = new Set<string>();
    const runningSessionSet = new Set<string>();
    for (const s of detail.agent_sessions ?? []) {
      if (s.status === "dispatched") {
        dispatchedSet.add(`node:${s.node_key}`);
      } else if (s.status === "running") {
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
          if (activeSet.has(k) || dispatchedSet.has(k) || isBooting) {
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

  const buildChatPrompt = (text: string, attachments: ChatAttachment[], slashCommand?: string) => {
    const parts: string[] = [];
    if (attachments.length > 0) {
      parts.push(`[files:${attachments.map((a) => a.name).join(",")}]`);
    }
    const baseText = text || (slashCommand ?? "");
    parts.push(baseText);
    const textAttachments = attachments.filter((a) => a.textPreview);
    if (textAttachments.length > 0) {
      parts.push(
        textAttachments
          .map((a) => `\n\n--- ${a.name} ---\n${a.textPreview!.slice(0, 4000)}`)
          .join("")
      );
    }
    return { baseText, fullPrompt: parts.join(" ") };
  };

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
      const { baseText, fullPrompt } = buildChatPrompt(text, attachments, slashCommand);
      const displayPrompt = baseText || "(附件)";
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
        content: displayPrompt,
        metadata_json: JSON.stringify({
          attachments: attachments.map((a) => ({ id: a.id, name: a.name, size: a.size, mime: a.mime })),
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
          fullPrompt,
          runtimeChoice || undefined,
          modelChoice || undefined,
          effortChoice || undefined
        );
        await loadAll();
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll().catch(() => {});
      } finally {
        sendingChatRef.current = false;
        setOptimisticHuman(null);
        setLiveTurn(null);
      }
    },
    [workspaceId, flowId, runtimeChoice, modelChoice, effortChoice, loadAll]
  );

  const isOrchestratorBusy =
    Boolean(liveTurn) || Boolean(detail?.orchestrator_busy);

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
    interruptedByUserRef.current = true;
    try {
      const interruptedNodes = await api.interruptOrchestrator(workspaceId, flowId);
      setBusyMsg(
        interruptedNodes.length > 0
          ? `已停止编排及子节点：${interruptedNodes.join(", ")}`
          : "已停止当前编排会话"
      );
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

  const handleRevertTurn = async (transcriptItemId: number) => {
    interruptedByUserRef.current = true;
    try {
      const deleted = await api.revertOrchestratorTurn(workspaceId, flowId, transcriptItemId);
      setQueuedMessages([]);
      setBusyMsg(`已退回该轮次（移除 ${deleted} 条对话记录，并重置恢复会话）`);
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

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
    const { fullPrompt } = buildChatPrompt(payload.text, payload.attachments);
    try {
      const delivered = await api.sendOrchestratorFollowup(workspaceId, flowId, fullPrompt);
      if (delivered) {
        await loadAll();
        return;
      }
      handleQueueMessage(payload);
      setBusyMsg("当前 Runtime 暂不支持运行中实时插入，已放入待发送队列");
    } catch (e) {
      handleQueueMessage(payload);
      setBusyMsg(`实时插入失败（已入队）：${String(e)}`);
    }
  };

  const handlePromoteQueuedToSteer = (item: QueuedFollowupItem) => {
    setQueuedMessages((prev) => prev.filter((q) => q.id !== item.id));
    void handleSteerMessage({ text: item.text, attachments: item.attachments });
  };

  const handleRecover = async () => {
    const rec = await api.recoverFlow(workspaceId, flowId);
    setBusyMsg(
      rec.interrupted_nodes.length > 0
        ? `中断节点: ${rec.interrupted_nodes.join(", ")}`
        : "恢复扫描完成，无中断节点"
    );
    await loadAll();
  };

  const handleInterruptNode = useCallback(
    (nodeKey: string) => {
      void (async () => {
        try {
          await api.interruptNode(workspaceId, flowId, nodeKey);
          await loadAll();
        } catch (e) {
          setBusyMsg(String(e));
        }
      })();
    },
    [workspaceId, flowId, loadAll]
  );

  const handleToggleArchive = async () => {
    if (!detail) return;
    try {
      if (detail.flow.status === "archived") {
        await api.unarchiveFlow(workspaceId, flowId);
      } else {
        await api.archiveFlow(workspaceId, flowId);
      }
      await loadAll();
    } catch (e) {
      setBusyMsg(String(e));
    }
  };

  const handleConfirmDelete = async () => {
    try {
      await api.deleteFlow(workspaceId, flowId);
      setDeleteModalOpen(false);
      onBack();
    } catch (e) {
      setBusyMsg(String(e));
      setDeleteModalOpen(false);
    }
  };

  const handleExecuteSlash = async (cmd: SlashCommandDef): Promise<boolean> => {
    if (!detail) return false;
    switch (cmd.command) {
      case "/diff": {
        setRightOpen(true);
        setRightTab("artifacts");
        return true;
      }
      case "/recover": {
        await handleRecover();
        return true;
      }
      default:
        return false;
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

  const effectivePaneWidths = useMemo(
    () =>
      computeEffectivePaneWidths(
        leftPaneWidth,
        rightPaneWidth,
        splitContainerWidth,
        rightOpen
      ),
    [leftPaneWidth, rightPaneWidth, splitContainerWidth, rightOpen]
  );

  const handleStartPaneResize = useCallback(
    (side: "left" | "right", e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || e.detail >= 2) return;
      e.preventDefault();
      dragCleanupRef.current?.();

      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      if (measuredWidth <= 0) return;

      const startX = e.clientX;
      const startLeft = effectivePaneWidths.left;
      const startRight = effectivePaneWidths.right;
      const resizerTotal = rightOpen ? RESIZER_SIZE * 2 : RESIZER_SIZE;
      const avail = Math.max(0, measuredWidth - resizerTotal);

      setResizingSide(side);
      const prevCursor = document.body.style.cursor;
      const prevUserSelect = document.body.style.userSelect;
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onPointerMove = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        if (side === "left") {
          const maxLeft = Math.max(
            MIN_LEFT_PANE_WIDTH,
            avail - MIN_CENTER_PANE_WIDTH - (rightOpen ? MIN_RIGHT_PANE_WIDTH : 0)
          );
          const nextLeft = Math.round(clamp(startLeft + dx, MIN_LEFT_PANE_WIDTH, maxLeft));
          setLeftPaneWidth(nextLeft);
          if (rightOpen) {
            const maxRightAllowed = avail - nextLeft - MIN_CENTER_PANE_WIDTH;
            if (startRight > maxRightAllowed) {
              setRightPaneWidth(
                Math.round(Math.max(MIN_RIGHT_PANE_WIDTH, maxRightAllowed))
              );
            } else {
              setRightPaneWidth(Math.round(startRight));
            }
          }
        } else {
          const maxRight = Math.max(
            MIN_RIGHT_PANE_WIDTH,
            avail - MIN_CENTER_PANE_WIDTH - MIN_LEFT_PANE_WIDTH
          );
          const nextRight = Math.round(clamp(startRight - dx, MIN_RIGHT_PANE_WIDTH, maxRight));
          setRightPaneWidth(nextRight);
          const maxLeftAllowed = avail - nextRight - MIN_CENTER_PANE_WIDTH;
          if (startLeft > maxLeftAllowed) {
            setLeftPaneWidth(Math.round(Math.max(MIN_LEFT_PANE_WIDTH, maxLeftAllowed)));
          } else {
            setLeftPaneWidth(Math.round(startLeft));
          }
        }
      };

      const finish = () => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevUserSelect;
        setResizingSide(null);
        dragCleanupRef.current = null;
      };

      dragCleanupRef.current = finish;
      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    },
    [effectivePaneWidths.left, effectivePaneWidths.right, rightOpen, splitContainerWidth]
  );

  const handleResizerKeyDown = useCallback(
    (side: "left" | "right", e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        if (side === "left") setLeftPaneWidth(DEFAULT_LEFT_PANE_WIDTH);
        else setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH);
        return;
      }
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      e.preventDefault();
      const step = e.shiftKey ? 48 : 16;
      const delta = e.key === "ArrowRight" ? step : -step;
      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      const resizerTotal = rightOpen ? RESIZER_SIZE * 2 : RESIZER_SIZE;
      const avail = Math.max(0, measuredWidth - resizerTotal);

      if (side === "left") {
        const maxLeft =
          avail > 0
            ? Math.max(
                MIN_LEFT_PANE_WIDTH,
                avail - MIN_CENTER_PANE_WIDTH - (rightOpen ? MIN_RIGHT_PANE_WIDTH : 0)
              )
            : 800;
        setLeftPaneWidth((prev) => Math.round(clamp(prev + delta, MIN_LEFT_PANE_WIDTH, maxLeft)));
      } else {
        const maxRight =
          avail > 0
            ? Math.max(
                MIN_RIGHT_PANE_WIDTH,
                avail - MIN_CENTER_PANE_WIDTH - MIN_LEFT_PANE_WIDTH
              )
            : 800;
        setRightPaneWidth((prev) =>
          Math.round(clamp(prev - delta, MIN_RIGHT_PANE_WIDTH, maxRight))
        );
      }
    },
    [rightOpen, splitContainerWidth]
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

  const pendingApprovals = detail.approvals.filter((a) => a.status === "pending").length;
  const isArchived = detail.flow.status === "archived";
  const persistedHumanArrived = Boolean(
    optimisticHuman &&
      orchMessages.some(
        (m) => m.role === "human" && m.id > optimisticAnchorIdRef.current
      )
  );
  const displayedOrchMessages =
    optimisticHuman && !persistedHumanArrived
      ? [...orchMessages, optimisticHuman]
      : orchMessages;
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
      (LIVE_SUBAGENT_STATUSES.has(selectedNodeRec.status) ||
        detail.active_nodes.includes(selectedNodeRec.node_key))
  );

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
      (LIVE_SUBAGENT_STATUSES.has(centerOrchNode.status) ||
        detail.active_nodes.includes(centerOrchNode.node_key))
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Button variant="secondary" size="sm" onClick={onBack}>
            <ArrowLeft size={14} /> 返回
          </Button>
          <h2 className="zf-view-title">{detail.flow.workflow_name}</h2>
          <Badge variant="neutral" mono>
            {detail.flow.flow_id}
          </Badge>
          <StatusBadge status={detail.flow.status} />
        </div>

        <div className="zf-view-actions">
          {pendingApprovals > 0 && (
            <Button variant="primary" size="sm" onClick={onOpenApprovals}>
              <ShieldAlert size={14} /> 待审批 ({pendingApprovals})
            </Button>
          )}
          <Button variant="secondary" size="sm" onClick={() => void handleRecover()}>
            <RotateCcw size={14} /> 恢复扫描
          </Button>
          <Button variant="secondary" size="sm" onClick={() => void handleToggleArchive()}>
            {isArchived ? <ArchiveRestore size={14} /> : <Archive size={14} />}
            {isArchived ? "恢复" : "归档"}
          </Button>
          <Button variant="danger" size="sm" onClick={() => setDeleteModalOpen(true)}>
            <Trash2 size={14} /> 删除
          </Button>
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
      </div>

      {busyMsg && (
        <ToastBanner tone="info" onClose={() => setBusyMsg(null)}>
          {busyMsg}
        </ToastBanner>
      )}

      <div
        ref={splitContainerRef}
        className={`zf-flow-detail-split ${rightOpen ? "" : "is-right-collapsed"} ${
          resizingSide ? "is-resizing" : ""
        }`.trim()}
      >
        {/* 左栏：对齐编排器风格的实时节点拓扑（支持子工作流钻取与面包屑导航） */}
        <Panel
          className="zf-split-pane zf-split-pane-left"
          style={{ flex: `0 0 ${effectivePaneWidths.left}px`, width: effectivePaneWidths.left }}
        >
          <PanelHeader
            title="节点拓扑"
            icon={<GitBranch size={14} />}
            actions={
              <Badge variant="neutral" className="zf-tabular">
                {detail.nodes.length}
              </Badge>
            }
          />
          <div
            style={{
              display: "flex",
              flexDirection: "column",
              flex: 1,
              minHeight: 0,
              position: "relative",
            }}
          >
            <FlowTopologyGraph
              flowId={detail.flow.flow_id}
              flowStatus={detail.flow.status}
              nodes={detail.nodes}
              edges={detail.edges}
              selectedNodeKey={selectedNode}
              activeNodeKeys={detail.active_nodes}
              scopeKey={topoScopeKey}
              onScopeChange={setTopoScopeKey}
              onSelectNode={handleSelectTraceNode}
              onViewOrchestratorTrace={handleViewWorkflowOrchestrator}
              onInterruptNode={handleInterruptNode}
            />
          </div>
        </Panel>

        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="调整拓扑节点与编排会话宽度"
          aria-valuenow={effectivePaneWidths.left}
          aria-valuemin={MIN_LEFT_PANE_WIDTH}
          tabIndex={0}
          title="拖拽调整宽度（双击重置）"
          className={`zf-pane-resizer ${resizingSide === "left" ? "is-dragging" : ""}`.trim()}
          onPointerDown={(e) => handleStartPaneResize("left", e)}
          onDoubleClick={() => setLeftPaneWidth(DEFAULT_LEFT_PANE_WIDTH)}
          onKeyDown={(e) => handleResizerKeyDown("left", e)}
        >
          <span className="zf-pane-resizer-line" />
        </div>

        {/* 中栏：T3 Code 1:1 编排会话区（支持在总编排与各工作流节点编排 Agent 轨迹间切换） */}
        <Panel className="zf-split-pane zf-split-pane-center">
          <PanelHeader
            title={centerOrchNode ? `编排会话 · ${centerOrchNode.title}` : "编排会话"}
            icon={centerOrchNode ? <FolderTree size={14} /> : <Bot size={14} />}
            actions={
              workflowNodes.length > 0 ? (
                <div className="zf-orch-scope-switcher">
                  <select
                    className="zf-select zf-orch-scope-select"
                    aria-label="切换编排 Agent 会话"
                    value={centerOrchKey ?? ""}
                    onChange={(e) => setCenterOrchKey(e.target.value || null)}
                  >
                    <option value="">总编排 Agent（主流程）</option>
                    {workflowNodes.map((wf) => {
                      const live =
                        detail.active_nodes.includes(wf.node_key) ||
                        LIVE_SUBAGENT_STATUSES.has(wf.status);
                      return (
                        <option key={wf.node_key} value={wf.node_key}>
                          {live ? "● " : ""}
                          工作流编排 · {wf.title} ({wf.node_key})
                        </option>
                      );
                    })}
                  </select>
                </div>
              ) : undefined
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
                  <StatusBadge status={centerOrchNode.status} />
                  {centerOrchSession && (
                    <Badge variant="neutral" mono>
                      {centerOrchSession.run_id}
                    </Badge>
                  )}
                  <Badge variant="neutral">Read-Only</Badge>
                </div>
                <div className="zf-suborch-banner-actions">
                  {centerOrchHasChildren && topoScopeKey !== centerOrchNode.node_key && (
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => setTopoScopeKey(centerOrchNode.node_key)}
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
                onRevertTurn={(id) => void handleRevertTurn(id)}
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
                onSelectModel={(rtId, mId, defEffort) => {
                  setRuntimeChoice(rtId);
                  setModelChoice(mId);
                  setEffortChoice(defEffort ?? "");
                }}
                onSelectEffort={setEffortChoice}
                onSend={handleSendChat}
                onExecuteSlash={handleExecuteSlash}
                isBusy={isOrchestratorBusy}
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

        {/* 右栏：轨迹 / 交付件 / 文档 */}
        {rightOpen && (
          <>
            <div
              role="separator"
              aria-orientation="vertical"
              aria-label="调整编排会话与右侧面板宽度"
              aria-valuenow={effectivePaneWidths.right}
              aria-valuemin={MIN_RIGHT_PANE_WIDTH}
              tabIndex={0}
              title="拖拽调整宽度（双击重置）"
              className={`zf-pane-resizer ${resizingSide === "right" ? "is-dragging" : ""}`.trim()}
              onPointerDown={(e) => handleStartPaneResize("right", e)}
              onDoubleClick={() => setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH)}
              onKeyDown={(e) => handleResizerKeyDown("right", e)}
            >
              <span className="zf-pane-resizer-line" />
            </div>

            <Panel
              className="zf-split-pane zf-split-pane-right"
              style={{
                flex: `0 0 ${effectivePaneWidths.right}px`,
                width: effectivePaneWidths.right,
              }}
            >
              <PanelHeader>
                <SegmentedControl<"subagent" | "artifacts" | "docs">
                  fullWidth
                  value={rightTab}
                  onChange={setRightTab}
                  options={[
                    { value: "subagent", label: "轨迹" },
                    { value: "artifacts", label: "交付件", count: groupedArtifacts.length },
                    { value: "docs", label: "文档" },
                  ]}
                />
              </PanelHeader>

              <PanelBody
                style={
                  rightTab === "subagent" ||
                  rightTab === "docs" ||
                  (rightTab === "artifacts" && activePreviewRecord)
                    ? { overflow: "hidden" }
                    : undefined
                }
              >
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
                                const live =
                                  detail.active_nodes.includes(n.node_key) ||
                                  LIVE_SUBAGENT_STATUSES.has(n.status);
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
                                  LIVE_SUBAGENT_STATUSES.has(n.status);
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
                          {selectedNodeRec && <StatusBadge status={selectedNodeRec.status} />}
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
                              title="在中栏展开查看该工作流编排 Agent 会话轨迹"
                              onClick={() => setCenterOrchKey(selectedNodeRec.node_key)}
                            >
                              <Maximize2 size={11} /> 中栏查看
                            </Button>
                          )}
                          {selectedNodeRec?.kind === "workflow" &&
                            selectedHasChildren &&
                            topoScopeKey !== selectedNodeRec.node_key && (
                              <Button
                                variant="ghost"
                                size="xs"
                                title="在左侧拓扑进入该工作流节点内部"
                                onClick={() => setTopoScopeKey(selectedNodeRec.node_key)}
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

      <Modal
        open={deleteModalOpen}
        onClose={() => setDeleteModalOpen(false)}
        title="删除工作流"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteModalOpen(false)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>
              删除
            </Button>
          </>
        }
      >
        <p style={{ margin: 0, fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确认删除工作流 <code className="zf-inline-code">{detail.flow.flow_id}</code>？此操作不可恢复。
        </p>
      </Modal>
    </div>
  );
}

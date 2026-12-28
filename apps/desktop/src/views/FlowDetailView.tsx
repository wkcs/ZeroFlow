import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  ArrowLeft,
  BookMarked,
  Bot,
  FolderTree,
  Maximize2,
  Moon,
  PanelRightOpen,
  RotateCcw,
  Save,
  Shield,
  Square,
  Workflow,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import {
  ArtifactPreview,
  type ArtifactPreviewMode,
} from "../components/artifacts/ArtifactPreview";
import { ArtifactsBrowserPane } from "../components/browser/ArtifactsBrowserPane";
import { BrowserNewTabPane } from "../components/browser/BrowserNewTabPane";
import {
  ContentBrowserPane,
  ContentBrowserTabBar,
} from "../components/browser/ContentBrowserPane";
import { WorkspaceFileTreePane } from "../components/browser/WorkspaceFileTreePane";
import { WorkspaceFileViewerPane } from "../components/browser/WorkspaceFileViewerPane";
import { WorkspaceTerminalPane } from "../components/browser/WorkspaceTerminalPane";
import {
  createDefaultBrowserTabs,
  type ContentBrowserTab,
} from "../components/browser/browserTypes";
import { InlineAgentDrawer } from "../components/config/InlineAgentDrawer";
import { useRegisterQuoteToChatHandler } from "../components/context-menu";
import { ChatComposer, type QuotedInsertionPayload } from "../components/chat/ChatComposer";
import { InlineApprovalDock } from "../components/chat/InlineApprovalDock";
import {
  MessagesTimeline,
  type UndoAssistantPayload,
} from "../components/chat/MessagesTimeline";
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
  Checkbox,
  EmptyState,
  Field,
  Input,
  Modal,
  SegmentedControl,
  Select,
  StatusBadge,
  Textarea,
  HorizontalScrollStrip,
  TitlebarPortal,
  resolveFlowDisplayStatus,
  resolveNodeDisplayStatus,
  toast,
} from "../components/ui";
import type {
  AgentProfile,
  ApprovalVerdict,
  ArtifactVersionRecord,
  AutonomyProfile,
  ChatAttachmentUpload,
  FlowDetail,
  FlowRecord,
  GraphPatchTx,
  NodeOverrideInput,
  ResiliencePolicy,
  RuntimeView,
  SharedMcpServer,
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
  sharedMcps?: SharedMcpServer[];
  activeWorkspace: WorkspaceRecord | null;
  focusNodeKey?: string | null;
  onFocusNodeConsumed?: () => void;
  isVisible?: boolean;
  onOpenApprovals: () => void;
  onOpenSettings?: () => void;
  onAgentsUpdated?: (next: AgentProfile[]) => void;
  onFlowForked?: (flow: FlowRecord) => void;
  onOpenPlaybookInStudio?: (workflowYaml: string, publishedEntryKey?: string | null) => void;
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

const RIGHT_PANE_WIDTH_STORAGE_KEY = "zeroflow.flowDetail.browserWidth.v5";
const DEFAULT_RIGHT_PANE_WIDTH = 560;
const MIN_CENTER_PANE_WIDTH = 360;
const MIN_RIGHT_PANE_WIDTH = 340;
const RESIZER_SIZE = 9;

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
  sharedMcps = [],
  activeWorkspace,
  focusNodeKey = null,
  onFocusNodeConsumed,
  isVisible = true,
  onOpenApprovals,
  onOpenSettings,
  onAgentsUpdated,
  onFlowForked,
  onOpenPlaybookInStudio,
}: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [recovering, setRecovering] = useState(false);
  const [agentDrawer, setAgentDrawer] = useState<{
    open: boolean;
    mode: "edit" | "create" | "clone";
    agent: AgentProfile | null;
  }>({ open: false, mode: "edit", agent: null });
  const [topoScopeKey, setTopoScopeKey] = useState<string | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [centerOrchKey, setCenterOrchKey] = useState<string | null>(null);
  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [centerOrchMessages, setCenterOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [optimisticHuman, setOptimisticHuman] = useState<TranscriptItemRecord | null>(null);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);
  const [subMessagesByNode, setSubMessagesByNode] = useState<
    Record<string, TranscriptItemRecord[]>
  >({});
  const [liveSubTurns, setLiveSubTurns] = useState<Record<string, LiveStreamingTurn>>({});
  const [queuedMessages, setQueuedMessages] = useState<QueuedFollowupItem[]>([]);
  const [restoredDraft, setRestoredDraft] = useState<{
    id: number;
    text: string;
    attachments: ChatAttachment[];
  } | null>(null);
  const [quotedInsertion, setQuotedInsertion] = useState<QuotedInsertionPayload | null>(null);
  const [runtimeChoice, setRuntimeChoice] = useState<string>("");
  const [modelChoice, setModelChoice] = useState<string>("");
  const [effortChoice, setEffortChoice] = useState<string>("");
  const [providerCommands, setProviderCommands] = useState<SlashCommandDescriptor[]>([]);
  const [providerCommandsLoading, setProviderCommandsLoading] = useState<boolean>(false);
  const [sharedSkills, setSharedSkills] = useState<SharedSkill[]>([]);
  const [browserOpen, setBrowserOpen] = useState(true);
  const [browserMaximized, setBrowserMaximized] = useState(false);
  const [browserTabs, setBrowserTabs] = useState<ContentBrowserTab[]>(() =>
    createDefaultBrowserTabs()
  );
  const [activeBrowserTabId, setActiveBrowserTabId] = useState<string>("core:canvas");
  const [artifactModalTarget, setArtifactModalTarget] = useState<{
    artifactKey: string;
    version: number;
    mode: ArtifactPreviewMode;
  } | null>(null);
  const termSeqRef = useRef<number>(2);
  const newTabSeqRef = useRef<number>(1);
  const [resilienceModalOpen, setResilienceModalOpen] = useState(false);
  const [editAutonomy, setEditAutonomy] = useState<AutonomyProfile>("standard");
  const [editMaxRetries, setEditMaxRetries] = useState<number>(0);
  const [editBackoffSecs, setEditBackoffSecs] = useState<number>(10);
  const [editFallbackChain, setEditFallbackChain] = useState<string>("");
  const [editNotifyBlocker, setEditNotifyBlocker] = useState<boolean>(true);
  const [savingResilience, setSavingResilience] = useState<boolean>(false);

  // M4 Run-to-Playbook 沉淀弹窗状态
  const [playbookModalOpen, setPlaybookModalOpen] = useState(false);
  const [pbId, setPbId] = useState("");
  const [pbName, setPbName] = useState("");
  const [pbVersion, setPbVersion] = useState("1.0.0");
  const [pbDesc, setPbDesc] = useState("");
  const [pbTags, setPbTags] = useState("playbook, engineering");
  const [pbIncludePatches, setPbIncludePatches] = useState(true);
  const [pbPublishMarket, setPbPublishMarket] = useState(true);
  const [exportingPlaybook, setExportingPlaybook] = useState(false);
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

  const getArtifactGroupCount = useCallback(() => {
    const artifacts = detailRef.current?.artifacts ?? [];
    return new Set(artifacts.map((a) => a.artifact_key)).size;
  }, []);

  // 打开或聚焦核心内容浏览器标签（画布 / 交付件 / 文件 / 终端）
  const openCoreBrowserTab = useCallback(
    (kind: "canvas" | "artifacts" | "files" | "terminal") => {
      const id = `core:${kind}`;
      const titleMap: Record<typeof kind, string> = {
        canvas: "画布",
        artifacts: "交付件",
        files: "文件",
        terminal: "终端",
      };
      setBrowserOpen(true);
      setBrowserTabs((prev) => {
        if (prev.some((t) => t.id === id)) return prev;
        const created: ContentBrowserTab =
          kind === "terminal"
            ? { id, kind, title: titleMap[kind], sessionId: `term:${flowId}:1` }
            : kind === "artifacts"
            ? { id, kind, title: titleMap[kind], count: getArtifactGroupCount() }
            : { id, kind, title: titleMap[kind] };
        return [...prev, created];
      });
      setActiveBrowserTabId(id);
    },
    [flowId, getArtifactGroupCount]
  );

  // 打开独立节点对话轨迹标签页（一条轨迹一个标签页，同节点复用并聚焦）
  const openNodeTraceTab = useCallback((nodeKey: string) => {
    if (!nodeKey) return;
    const id = `trace:${nodeKey}`;
    const matched = detailRef.current?.nodes.find((n) => n.node_key === nodeKey);
    const title = matched?.title || nodeKey;
    setSelectedNode(nodeKey);
    setBrowserOpen(true);
    setBrowserTabs((prev) => {
      if (prev.some((t) => t.id === id)) return prev;
      return [...prev, { id, kind: "trace", title, nodeKey }];
    });
    setActiveBrowserTabId(id);
  }, []);

  // 切换激活内容浏览器标签，若为轨迹标签则同步选中节点
  const handleActivateBrowserTab = useCallback(
    (tabId: string) => {
      setActiveBrowserTabId(tabId);
      const target = browserTabs.find((t) => t.id === tabId);
      if (target?.kind === "trace" && target.nodeKey) {
        setSelectedNode(target.nodeKey);
      }
    },
    [browserTabs]
  );

  // 打开独立工作区文件预览标签（同路径复用）
  const openWorkspaceFileTab = useCallback((filePath: string, relPath: string) => {
    const id = `file:${filePath}`;
    const baseName = relPath.split(/[\\/]/).pop() || filePath.split(/[\\/]/).pop() || "文件";
    setBrowserOpen(true);
    setBrowserTabs((prev) => {
      if (prev.some((t) => t.id === id)) return prev;
      return [...prev, { id, kind: "file", title: baseName, filePath, relPath }];
    });
    setActiveBrowserTabId(id);
  }, []);

  // 打开独立交付件预览标签（同 artifactKey 复用）
  const openArtifactBrowserTab = useCallback(
    (rec: ArtifactVersionRecord, mode: ArtifactPreviewMode = "preview") => {
      const id = `artifact:${rec.artifact_key}`;
      setBrowserOpen(true);
      setBrowserTabs((prev) => {
        const exists = prev.find((t) => t.id === id);
        if (exists) {
          return prev.map((t) =>
            t.id === id
              ? { ...t, version: rec.version, initialMode: mode }
              : t
          );
        }
        return [
          ...prev,
          {
            id,
            kind: "artifact",
            title: rec.name || rec.artifact_key,
            artifactKey: rec.artifact_key,
            version: rec.version,
            initialMode: mode,
          },
        ];
      });
      setActiveBrowserTabId(id);
    },
    []
  );

  const handleQuoteSelectionToChat = useCallback((quotedText: string) => {
    setCenterOrchKey(null);
    setQuotedInsertion({
      id: Date.now() + Math.random(),
      text: quotedText,
    });
  }, []);

  useRegisterQuoteToChatHandler(handleQuoteSelectionToChat, isVisible);

  const handleCloseBrowserTab = useCallback(
    (tabId: string) => {
      setBrowserTabs((prev) => {
        const target = prev.find((t) => t.id === tabId);
        if (target?.kind === "terminal" && target.sessionId) {
          void api.ptyClose(target.sessionId).catch(() => {});
        }
        const idx = prev.findIndex((t) => t.id === tabId);
        const next = prev.filter((t) => t.id !== tabId);
        if (activeBrowserTabId === tabId) {
          const fallback = next[Math.min(idx, next.length - 1)] ?? null;
          setActiveBrowserTabId(fallback?.id ?? "");
        }
        return next;
      });
    },
    [activeBrowserTabId]
  );

  const handleCloseOtherBrowserTabs = useCallback((keepTabId: string) => {
    setBrowserTabs((prev) => {
      const target = prev.find((t) => t.id === keepTabId);
      if (!target) return prev;
      for (const tab of prev) {
        if (tab.id !== keepTabId && tab.kind === "terminal" && tab.sessionId) {
          void api.ptyClose(tab.sessionId).catch(() => {});
        }
      }
      return [target];
    });
    setActiveBrowserTabId(keepTabId);
  }, []);

  const handleCloseRightBrowserTabs = useCallback(
    (anchorTabId: string) => {
      setBrowserTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === anchorTabId);
        if (idx < 0 || idx >= prev.length - 1) return prev;
        const removed = prev.slice(idx + 1);
        for (const tab of removed) {
          if (tab.kind === "terminal" && tab.sessionId) {
            void api.ptyClose(tab.sessionId).catch(() => {});
          }
        }
        const next = prev.slice(0, idx + 1);
        if (removed.some((t) => t.id === activeBrowserTabId)) {
          setActiveBrowserTabId(anchorTabId);
        }
        return next;
      });
    },
    [activeBrowserTabId]
  );

  const handleAddBrowserNewTab = useCallback(() => {
    const id = `newtab:${newTabSeqRef.current++}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [...prev, { id, kind: "newtab", title: "新标签页" }]);
    setActiveBrowserTabId(id);
  }, []);

  const handleAddTerminalTab = useCallback(() => {
    const num = termSeqRef.current++;
    const id = `term:${flowId}:${num}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [
      ...prev,
      { id, kind: "terminal", title: `终端 ${num}`, sessionId: id },
    ]);
    setActiveBrowserTabId(id);
  }, [flowId]);

  // 将“新标签页”原地替换为选中的面板、节点轨迹或文件
  const replaceNewTabOrOpen = useCallback(
    (
      newTabId: string,
      target:
        | { mode: "core"; kind: "canvas" | "artifacts" | "files" | "terminal" }
        | { mode: "trace"; nodeKey: string }
        | { mode: "file"; filePath: string; relPath: string }
    ) => {
      if (target.mode === "core") {
        const existingId = `core:${target.kind}`;
        const hasExisting = browserTabs.some((t) => t.id === existingId);
        if (hasExisting) {
          setBrowserTabs((prev) => prev.filter((t) => t.id !== newTabId));
          setActiveBrowserTabId(existingId);
          return;
        }
        const titleMap = {
          canvas: "画布",
          artifacts: "交付件",
          files: "文件",
          terminal: "终端",
        };
        const created: ContentBrowserTab =
          target.kind === "terminal"
            ? {
                id: existingId,
                kind: "terminal",
                title: titleMap[target.kind],
                sessionId: `term:${flowId}:${termSeqRef.current++}`,
              }
            : target.kind === "artifacts"
            ? {
                id: existingId,
                kind: "artifacts",
                title: titleMap[target.kind],
                count: getArtifactGroupCount(),
              }
            : { id: existingId, kind: target.kind, title: titleMap[target.kind] };
        setBrowserTabs((prev) => prev.map((t) => (t.id === newTabId ? created : t)));
        setActiveBrowserTabId(existingId);
        return;
      }

      if (target.mode === "trace") {
        const traceTabId = `trace:${target.nodeKey}`;
        const hasTrace = browserTabs.some((t) => t.id === traceTabId);
        setSelectedNode(target.nodeKey);
        if (hasTrace) {
          setBrowserTabs((prev) => prev.filter((t) => t.id !== newTabId));
          setActiveBrowserTabId(traceTabId);
          return;
        }
        const matched = detailRef.current?.nodes.find((n) => n.node_key === target.nodeKey);
        const title = matched?.title || target.nodeKey;
        setBrowserTabs((prev) =>
          prev.map((t) =>
            t.id === newTabId
              ? { id: traceTabId, kind: "trace", title, nodeKey: target.nodeKey }
              : t
          )
        );
        setActiveBrowserTabId(traceTabId);
        return;
      }

      const fileTabId = `file:${target.filePath}`;
      const hasFile = browserTabs.some((t) => t.id === fileTabId);
      if (hasFile) {
        setBrowserTabs((prev) => prev.filter((t) => t.id !== newTabId));
        setActiveBrowserTabId(fileTabId);
        return;
      }
      const baseName =
        target.relPath.split(/[\\/]/).pop() ||
        target.filePath.split(/[\\/]/).pop() ||
        "文件";
      setBrowserTabs((prev) =>
        prev.map((t) =>
          t.id === newTabId
            ? {
                id: fileTabId,
                kind: "file",
                title: baseName,
                filePath: target.filePath,
                relPath: target.relPath,
              }
            : t
        )
      );
      setActiveBrowserTabId(fileTabId);
    },
    [browserTabs, flowId, getArtifactGroupCount]
  );

  // 快捷键 1 / 2 / 3 / 4 / 5 快速切换右侧浏览器：画布 / 轨迹 / 交付件 / 文件 / 终端
  useEffect(() => {
    if (!isVisible) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey) return;
      const target = e.target as HTMLElement | null;
      const tag = target?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      // 跳过内嵌 xterm 终端内部按键，避免干扰 Shell 输入
      if (target?.closest(".xterm")) return;
      if (e.key === "1") openCoreBrowserTab("canvas");
      else if (e.key === "2") {
        const existingTrace = [...browserTabs].reverse().find((t) => t.kind === "trace");
        if (existingTrace) {
          setBrowserOpen(true);
          handleActivateBrowserTab(existingTrace.id);
        } else if (selectedNode) {
          openNodeTraceTab(selectedNode);
        } else {
          handleAddBrowserNewTab();
        }
      } else if (e.key === "3") openCoreBrowserTab("artifacts");
      else if (e.key === "4") openCoreBrowserTab("files");
      else if (e.key === "5") openCoreBrowserTab("terminal");
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    isVisible,
    browserTabs,
    selectedNode,
    openCoreBrowserTab,
    openNodeTraceTab,
    handleActivateBrowserTab,
    handleAddBrowserNewTab,
  ]);

  // 支持从运行态势大盘或决策收件箱直跳具体节点轨迹
  useEffect(() => {
    if (!focusNodeKey || !detail) return;
    const found = detail.nodes.find((n) => n.node_key === focusNodeKey);
    if (found) {
      if (found.parent_node_key) {
        setTopoScopeKey(found.parent_node_key);
      }
      openNodeTraceTab(found.node_key);
    }
    onFocusNodeConsumed?.();
  }, [focusNodeKey, detail, onFocusNodeConsumed, openNodeTraceTab]);

  // 切换会话时重置本会话临时预览标签与终端会话（默认仅打开画布）
  useEffect(() => {
    loadSeqRef.current += 1;
    detailRef.current = null;
    sendingChatRef.current = false;
    clearAllLiveState();
    setOptimisticHuman(null);
    setTopoScopeKey(null);
    setSelectedNode(null);
    setCenterOrchKey(null);
    setSubMessagesByNode({});
    setCenterOrchMessages([]);
    setArtifactModalTarget(null);
    setBrowserTabs(createDefaultBrowserTabs());
    setActiveBrowserTabId("core:canvas");
    setBrowserMaximized(false);
    termSeqRef.current = 2;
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

    const chosenRt =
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
    const pickedModel =
      chosenRt.default_model ??
      models.find((m) => m.is_default)?.id ??
      models[0]?.id ??
      "";
    const modelObj = models.find((m) => m.id === pickedModel);
    const pickedEffort =
      chosenRt.default_reasoning_effort ??
      modelObj?.default_reasoning_effort ??
      "";

    setRuntimeChoice(chosenRt.runtime_id);
    setModelChoice(pickedModel);
    setEffortChoice(pickedEffort);
  }, [runtimeChoice, runtimeConfigs]);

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

  const activeTraceTabNodeKey = useMemo(() => {
    const active = browserTabs.find((t) => t.id === activeBrowserTabId);
    return active?.kind === "trace" ? active.nodeKey ?? null : null;
  }, [browserTabs, activeBrowserTabId]);

  // 当节点元数据更新时，自动同步已打开轨迹标签页的显示标题
  useEffect(() => {
    if (!detail?.nodes.length) return;
    const titleByKey = new Map(detail.nodes.map((n) => [n.node_key, n.title]));
    setBrowserTabs((prev) => {
      let changed = false;
      const next = prev.map((t) => {
        if (t.kind === "trace" && t.nodeKey) {
          const resolvedTitle = titleByKey.get(t.nodeKey) || t.nodeKey;
          if (t.title !== resolvedTitle) {
            changed = true;
            return { ...t, title: resolvedTitle };
          }
        }
        return t;
      });
      return changed ? next : prev;
    });
  }, [detail?.nodes]);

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
      if (activeTraceTabNodeKey) {
        try {
          const items = await api.listTranscripts(flowId, "subagent", activeTraceTabNodeKey);
          if (!cancelled) {
            setSubMessagesByNode((prev) => ({
              ...prev,
              [activeTraceTabNodeKey]: items,
            }));
          }
        } catch {
          // ignore transient fetch errors
        }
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
  }, [flowId, activeTraceTabNodeKey, centerOrchKey, detail]);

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
    const activeSet = new Set(detail.active_nodes ?? []);
    const latestSessionStatusByNode = new Map<string, string>();
    for (const s of detail.agent_sessions ?? []) {
      latestSessionStatusByNode.set(s.node_key, s.status);
    }

    const runningKeys = new Set<string>();

    // 1. 后端实时活跃节点（排除总编排）
    for (const nk of detail.active_nodes ?? []) {
      if (nk && nk !== "_orchestrator") {
        runningKeys.add(nk);
      }
    }

    // 2. 与画布同口径：凡是展示为 running / expanding / verifying 的工作流与任务节点全部纳入
    for (const n of detail.nodes) {
      if (n.kind === "start" || n.kind === "end" || n.node_key === "_orchestrator") {
        continue;
      }
      const displayStatus = resolveNodeDisplayStatus(
        n.status,
        n.kind,
        activeSet.has(n.node_key),
        hasActiveInSubtree(n.node_key, detail),
        latestSessionStatusByNode.get(n.node_key) ?? null
      );
      if (
        displayStatus === "running" ||
        displayStatus === "expanding" ||
        displayStatus === "verifying"
      ) {
        runningKeys.add(n.node_key);
      }
    }

    // 3. 最新会话处于 running / dispatched 且尚未终态的节点
    const byKey = new Map(detail.nodes.map((n) => [n.node_key, n]));
    for (const [nk, st] of latestSessionStatusByNode.entries()) {
      if (!nk || nk === "_orchestrator") continue;
      if (st === "running" || st === "dispatched") {
        const rec = byKey.get(nk);
        if (
          !rec ||
          (rec.status !== "completed" &&
            rec.status !== "failed" &&
            rec.status !== "interrupted" &&
            rec.status !== "cancelled" &&
            rec.status !== "paused")
        ) {
          runningKeys.add(nk);
        }
      }
    }

    // 4. 正在实时输出流式增量的子节点
    for (const key of Object.keys(liveSubTurns)) {
      const nk = key.startsWith("node:") ? key.slice(5) : key;
      if (nk && nk !== "_orchestrator") {
        runningKeys.add(nk);
      }
    }

    // 按流程节点声明顺序排列，未在 nodes 列表中的按字母序追加在末尾
    const ordered: string[] = [];
    for (const n of detail.nodes) {
      if (runningKeys.has(n.node_key)) {
        ordered.push(n.node_key);
        runningKeys.delete(n.node_key);
      }
    }
    const remaining = Array.from(runningKeys).sort();
    return [...ordered, ...remaining];
  }, [detail, liveSubTurns]);

  const runningChildNodeItems = useMemo(() => {
    if (!detail) return [];
    const byKey = new Map(detail.nodes.map((n) => [n.node_key, n]));
    return runningChildNodes.map((nk) => {
      const rec = byKey.get(nk);
      return {
        nodeKey: nk,
        label: rec?.title || nk,
        kind: rec?.kind,
      };
    });
  }, [detail, runningChildNodes]);

  const isOrchestratorTurnBusy =
    Boolean(liveTurn) || Boolean(detail?.orchestrator_busy);
  const isOrchestratorBusy =
    isOrchestratorTurnBusy || runningChildNodes.length > 0;

  // 当前总编排轮次空闲且非用户主动暂停时，自动取出待发送队列中的下一条追加消息并发送
  // （不依赖 wasBusy 边沿触发，也不被后台子节点长时间阻塞，避免追加消息在状态切换瞬间卡死队列）
  useEffect(() => {
    prevBusyRef.current = isOrchestratorBusy;
    if (
      !isOrchestratorTurnBusy &&
      !sendingChatRef.current &&
      queuedMessages.length > 0 &&
      !interruptedByUserRef.current
    ) {
      const [nextItem, ...rest] = queuedMessages;
      setQueuedMessages(rest);
      void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
    }
  }, [isOrchestratorBusy, isOrchestratorTurnBusy, queuedMessages, handleSendChat]);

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
    // 用户主动追加新消息时清除暂停抑制标记，确保本轮结束后可正常发送
    interruptedByUserRef.current = false;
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
    interruptedByUserRef.current = false;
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
        toast.ok("已将追加消息插入当前对话");
        await loadAll();
        return;
      }
      // 若调用期间主回合恰好已结束，直接发起下一轮发送而非滞留在队列里
      if (!detailRef.current?.orchestrator_busy && !sendingChatRef.current) {
        await handleSendChat(payload);
        return;
      }
      handleQueueMessage(payload);
      toast.info("当前会话暂不可实时插入，已放入待发送队列将在本轮结束后自动发送");
    } catch (e) {
      if (!detailRef.current?.orchestrator_busy && !sendingChatRef.current) {
        await handleSendChat(payload);
        return;
      }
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

  const handleUpdateNodeOverrides = useCallback(
    async (
      nodeKey: string,
      patch: Omit<NodeOverrideInput, "workspace_id" | "flow_id" | "node_key">
    ) => {
      try {
        const updated = await api.updateNodeOverrides({
          workspace_id: workspaceId,
          flow_id: flowId,
          node_key: nodeKey,
          ...patch,
        });
        await loadAll();
        toast.ok(`已应用节点「${updated.title || nodeKey}」的就地配置覆写`);
      } catch (e) {
        toast.err(String(e));
        throw e;
      }
    },
    [workspaceId, flowId, loadAll]
  );

  const handleSubmitFlowApproval = useCallback(
    async (approvalId: string, verdict: ApprovalVerdict) => {
      try {
        await api.submitApproval(workspaceId, approvalId, verdict);
        toast.ok(
          verdict.verdict === "approve_plan"
            ? `已点燃动态子图（${verdict.tasks.length} 个子任务）`
            : "已提交决策裁决"
        );
        await loadAll();
      } catch (e) {
        toast.err(`审批提交失败：${String(e)}`);
        throw e;
      }
    },
    [workspaceId, loadAll]
  );

  const handleApplyGraphPatch = useCallback(
    async (patch: GraphPatchTx) => {
      try {
        const res = await api.applyGraphPatchTx(workspaceId, flowId, patch);
        toast.ok(`事务热改图已生效（${res.applied_ops} 项变更）`);
        await loadAll();
      } catch (e) {
        toast.err(`热改图被拦截：${String(e)}`);
        throw e;
      }
    },
    [workspaceId, flowId, loadAll]
  );

  const handleRecoverFlow = useCallback(async () => {
    setRecovering(true);
    try {
      const plan = await api.recoverFlow(workspaceId, flowId);
      await loadAll();
      toast.ok(
        `断点恢复完成：${plan.interrupted_nodes.length} 个中断节点已就绪，${plan.pending_approvals.length} 个待审批`
      );
    } catch (e) {
      toast.err(`断点恢复失败：${String(e)}`);
    } finally {
      setRecovering(false);
    }
  }, [workspaceId, flowId, loadAll]);

  const handleExecuteSlash = async (cmd: SlashCommandDef): Promise<boolean> => {
    if (!detail) return false;
    switch (cmd.command) {
      case "/diff": {
        openCoreBrowserTab("artifacts");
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
    return Array.from(byKey.entries()).map(([artifactKey, versions]) => {
      const sorted = [...versions].sort((a, b) => b.version - a.version);
      return {
        artifactKey,
        latest: sorted[0],
        versions: sorted,
      };
    });
  }, [detail?.artifacts]);

  // 同步交付件总数角标到浏览器“交付件”标签上
  useEffect(() => {
    const count = groupedArtifacts.length;
    setBrowserTabs((prev) => {
      let changed = false;
      const next = prev.map((t) => {
        if (t.id === "core:artifacts" && t.count !== count) {
          changed = true;
          return { ...t, count };
        }
        return t;
      });
      return changed ? next : prev;
    });
  }, [groupedArtifacts.length]);

  const modalArtifactGroup = useMemo(() => {
    if (!artifactModalTarget) return null;
    return groupedArtifacts.find((g) => g.artifactKey === artifactModalTarget.artifactKey) ?? null;
  }, [groupedArtifacts, artifactModalTarget]);

  const modalArtifactRecord = useMemo(() => {
    if (!artifactModalTarget || !modalArtifactGroup) return null;
    return (
      modalArtifactGroup.versions.find((v) => v.version === artifactModalTarget.version) ??
      modalArtifactGroup.latest
    );
  }, [modalArtifactGroup, artifactModalTarget]);

  const effectiveRightPaneWidth = useMemo(
    () => Math.round(computeEffectiveRightPaneWidth(rightPaneWidth, splitContainerWidth)),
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

  const handleSelectTraceNode = useCallback(
    (nodeKey: string) => {
      openNodeTraceTab(nodeKey);
    },
    [openNodeTraceTab]
  );

  const handleViewWorkflowOrchestrator = useCallback(
    (nodeKey: string) => {
      openNodeTraceTab(nodeKey);
    },
    [openNodeTraceTab]
  );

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

  const flowResilienceState = useMemo<{
    autonomy: AutonomyProfile;
    resilience: ResiliencePolicy;
  }>(() => {
    const defaults: { autonomy: AutonomyProfile; resilience: ResiliencePolicy } = {
      autonomy: "standard",
      resilience: {
        max_auto_retries: 0,
        retry_backoff_secs: 10,
        fallback_chain: [],
        notify_on_blocker: true,
      },
    };
    const raw = detail?.flow.workflow_yaml;
    if (!raw) return defaults;
    try {
      const parsed = yaml.load(raw) as {
        autonomy_profile?: AutonomyProfile;
        resilience?: Partial<ResiliencePolicy>;
      } | null;
      return {
        autonomy: parsed?.autonomy_profile ?? "standard",
        resilience: {
          max_auto_retries: parsed?.resilience?.max_auto_retries ?? 0,
          retry_backoff_secs: parsed?.resilience?.retry_backoff_secs ?? 10,
          fallback_chain: parsed?.resilience?.fallback_chain ?? [],
          notify_on_blocker: parsed?.resilience?.notify_on_blocker ?? true,
        },
      };
    } catch {
      return defaults;
    }
  }, [detail?.flow.workflow_yaml]);

  const handleForkFromNode = useCallback(
    async (
      nodeKey: string,
      overrides: {
        override_agent?: string | null;
        override_runtime?: string | null;
        override_model?: string | null;
        override_prompt_brief?: string | null;
      }
    ) => {
      try {
        const outcome = await api.forkFlowFromNode(workspaceId, {
          source_flow_id: flowId,
          from_node_key: nodeKey,
          override_agent: overrides.override_agent ?? null,
          override_runtime: overrides.override_runtime ?? null,
          override_model: overrides.override_model ?? null,
          override_prompt_brief: overrides.override_prompt_brief ?? null,
        });
        toast.ok(
          `时间分叉成功：${outcome.flow.flow_id}（保留 ${outcome.copied_nodes.length} 节点、${outcome.copied_artifacts} 交付件）`
        );
        onFlowForked?.(outcome.flow);
      } catch (e) {
        toast.err(`时间分叉失败：${String(e)}`);
        throw e;
      }
    },
    [flowId, onFlowForked, workspaceId]
  );

  if (!detail) {
    return (
      <Card padding="lg" style={{ margin: "32px auto", maxWidth: 360 }}>
        <EmptyState title="加载中..." />
      </Card>
    );
  }

  const workflowNodes = detail.nodes.filter((n) => n.kind === "workflow");
  const taskNodes = detail.nodes.filter((n) => n.kind === "task");
  const workNodes = detail.nodes.filter((n) => n.kind !== "start" && n.kind !== "end");
  const completedWorkCount = workNodes.filter((n) => n.status === "completed").length;
  const runningWorkCount = workNodes.filter(
    (n) => n.status === "running" || n.status === "expanding" || n.status === "verifying"
  ).length;
  const interruptedNodes = workNodes.filter((n) => n.status === "interrupted");
  const pendingApprovalCount = detail.approvals.filter((a) => a.status === "pending").length;
  const latestRootOrchSession = [...(detail.agent_sessions ?? [])]
    .reverse()
    .find((s) => s.node_key === "_orchestrator");
  const flowDisplayStatus = resolveFlowDisplayStatus({
    flowStatus: detail.flow.status,
    orchestratorBusy: isOrchestratorTurnBusy,
    activeNodeCount: runningChildNodes.length,
    runningNodeCount: runningWorkCount,
    interruptedNodeCount: interruptedNodes.length,
    pendingApprovalCount,
    orchestratorSessionStatus: latestRootOrchSession?.status ?? null,
  });

  // 统一计算每个节点的展示状态，保证画布、轨迹栏、主栏横幅与交付件卡片右上角口径一致
  const latestSessionStatusByNode = new Map<string, string>();
  for (const s of detail.agent_sessions ?? []) {
    latestSessionStatusByNode.set(s.node_key, s.status);
  }
  const activeNodeKeySet = new Set(detail.active_nodes ?? []);
  const nodeDisplayStatusMap: Record<string, string> = {};
  for (const n of detail.nodes) {
    if (n.kind === "start" && flowDisplayStatus === "paused" && n.status === "running") {
      nodeDisplayStatusMap[n.node_key] = "paused";
    } else {
      nodeDisplayStatusMap[n.node_key] = resolveNodeDisplayStatus(
        n.status,
        n.kind,
        activeNodeKeySet.has(n.node_key),
        hasActiveInSubtree(n.node_key, detail),
        latestSessionStatusByNode.get(n.node_key) ?? null
      );
    }
  }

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
    ? nodeDisplayStatusMap[centerOrchNode.node_key] ?? centerOrchNode.status
    : null;

  const renderChatPaneBody = () => (
    <>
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
              {(centerOrchHasChildren || centerOrchNode.is_dynamic) && (
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => {
                    setTopoScopeKey(centerOrchNode.node_key);
                    openCoreBrowserTab("canvas");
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
              <Button variant="secondary" size="xs" onClick={() => setCenterOrchKey(null)}>
                <ArrowLeft size={11} /> 返回总编排
              </Button>
            </div>
          </div>

          <MessagesTimeline
            items={centerOrchMessages}
            liveTurn={centerOrchLiveTurn}
            emptyTitle="该工作流节点的编排 Agent 暂未产生会话轨迹"
            workspaceId={workspaceId}
            flowId={flowId}
            runtimeConfigs={runtimeConfigs}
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
          <MessagesTimeline
            items={displayedOrchMessages}
            liveTurn={liveTurn}
            workspaceId={workspaceId}
            flowId={flowId}
            runtimeConfigs={runtimeConfigs}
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
            quotedInsertion={quotedInsertion}
            isBusy={isOrchestratorBusy}
            activeNodes={runningChildNodeItems}
            onClickActiveNode={openNodeTraceTab}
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
    </>
  );

  const openResilienceModal = () => {
    setEditAutonomy(flowResilienceState.autonomy);
    setEditMaxRetries(flowResilienceState.resilience.max_auto_retries);
    setEditBackoffSecs(flowResilienceState.resilience.retry_backoff_secs);
    setEditFallbackChain(flowResilienceState.resilience.fallback_chain.join(", "));
    setEditNotifyBlocker(flowResilienceState.resilience.notify_on_blocker);
    setResilienceModalOpen(true);
  };

  const handleSaveResilience = async () => {
    setSavingResilience(true);
    try {
      await api.updateFlowResilience(workspaceId, flowId, editAutonomy, {
        max_auto_retries: Math.max(0, Math.min(10, Number(editMaxRetries) || 0)),
        retry_backoff_secs: Math.max(0, Math.min(300, Number(editBackoffSecs) || 0)),
        fallback_chain: editFallbackChain
          .split(/[\n,]/)
          .map((s) => s.trim())
          .filter(Boolean),
        notify_on_blocker: editNotifyBlocker,
      });
      await loadAll();
      setResilienceModalOpen(false);
      toast.ok("已更新运行介入档位与容错自愈策略");
    } catch (e) {
      toast.err(`保存失败：${String(e)}`);
    } finally {
      setSavingResilience(false);
    }
  };

  const openPlaybookModal = () => {
    const baseSlug = detail.flow.workflow_id
      .toLowerCase()
      .replace(/[^a-z0-9_-]+/g, "-")
      .replace(/^-+|-+$/g, "");
    const suffix = detail.flow.flow_id.slice(-4).toLowerCase().replace(/[^a-z0-9]/g, "x");
    setPbId(`${baseSlug || "workflow"}-pb-${suffix}`);
    setPbName(`${detail.flow.workflow_name} · 实战沉淀`);
    setPbVersion("1.0.0");
    setPbDesc(`由工作流运行 ${detail.flow.flow_id} 沉淀的可复用工程 Playbook`);
    setPbTags("playbook, engineering");
    setPbIncludePatches(true);
    setPbPublishMarket(true);
    setPlaybookModalOpen(true);
  };

  const handleExportPlaybook = async () => {
    setExportingPlaybook(true);
    try {
      const res = await api.exportFlowAsPlaybook(workspaceId, flowId, {
        new_id: pbId.trim(),
        new_name: pbName.trim(),
        new_version: pbVersion.trim() || "1.0.0",
        description: pbDesc.trim(),
        tags: pbTags
          .split(/[,，]/)
          .map((s) => s.trim())
          .filter(Boolean),
        include_runtime_patches: pbIncludePatches,
        publish_to_market: pbPublishMarket,
      });
      setPlaybookModalOpen(false);
      const publishedKey =
        res.published_id && res.published_version
          ? `${res.published_id}@${res.published_version}`
          : null;
      toast.ok(
        publishedKey
          ? `已沉淀 Playbook 并发布为 ${publishedKey}（${res.node_count} 节点）`
          : `已沉淀 Playbook YAML（${res.node_count} 节点），正在编排工坊打开`
      );
      onOpenPlaybookInStudio?.(res.workflow_yaml, publishedKey);
    } catch (e) {
      toast.err(`沉淀 Playbook 失败：${String(e)}`);
    } finally {
      setExportingPlaybook(false);
    }
  };

  const renderBrowserTabContent = (tabItem: ContentBrowserTab, tabActive: boolean) => {
    switch (tabItem.kind) {
      case "canvas":
        return (
          <div className="zf-browser-canvas-wrap">
            <FlowTopologyGraph
              workspaceId={workspaceId}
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
              defaultRuntime={runtimeChoice || null}
              pendingApprovals={detail.approvals}
              scopeKey={topoScopeKey}
              visible={isVisible && browserOpen && activeBrowserTabId === tabItem.id}
              onScopeChange={setTopoScopeKey}
              onHighlightNode={setSelectedNode}
              onSelectNode={handleSelectTraceNode}
              onViewOrchestratorTrace={handleViewWorkflowOrchestrator}
              onInterruptNode={handleInterruptNode}
              onExpandDynamicNode={handleExpandDynamicNode}
              onUpdateNodeAgent={handleUpdateNodeAgent}
              onUpdateNodeOverrides={handleUpdateNodeOverrides}
              onSubmitApproval={handleSubmitFlowApproval}
              onApplyGraphPatch={handleApplyGraphPatch}
              onForkFromNode={handleForkFromNode}
              onEditAgent={(ag, mode) =>
                setAgentDrawer({ open: true, mode, agent: ag })
              }
              onOpenSettings={onOpenSettings}
            />
          </div>
        );

      case "trace": {
        const traceNodeKey = tabItem.nodeKey ?? selectedNode;
        const traceNodeRec = traceNodeKey
          ? detail.nodes.find((n) => n.node_key === traceNodeKey) ?? null
          : null;
        const traceParentWorkflow = traceNodeRec?.parent_node_key
          ? detail.nodes.find((n) => n.node_key === traceNodeRec.parent_node_key) ?? null
          : null;
        const traceHasChildren = Boolean(
          traceNodeRec &&
            detail.nodes.some((n) => n.parent_node_key === traceNodeRec.node_key)
        );
        const traceLatestSession = traceNodeKey
          ? [...(detail.agent_sessions ?? [])]
              .reverse()
              .find((s) => s.node_key === traceNodeKey) ?? null
          : null;
        const canStopTraceNode = Boolean(
          traceNodeRec &&
            (hasActiveInSubtree(traceNodeRec.node_key, detail, true) ||
              traceLatestSession?.status === "waiting_children")
        );
        const traceDisplayStatus = traceNodeRec
          ? nodeDisplayStatusMap[traceNodeRec.node_key] ?? traceNodeRec.status
          : null;
        const traceMessages = traceNodeKey ? subMessagesByNode[traceNodeKey] ?? [] : [];
        const traceLiveTurn = traceNodeKey ? liveSubTurns[`node:${traceNodeKey}`] ?? null : null;

        return (
          <div className="zf-trace-pane zf-browser-pad">
            <div className="zf-trace-toolbar">
              <div className="zf-trace-header-row">
                <div className="zf-trace-title-group">
                  {traceNodeRec?.kind === "workflow" && (
                    <Badge variant="info">
                      <Bot size={10} /> 编排 Agent
                    </Badge>
                  )}
                  <strong className="zf-trace-title zf-truncate" title={traceNodeRec?.title || traceNodeKey || ""}>
                    {traceNodeRec?.title || traceNodeKey || "未选择节点"}
                  </strong>
                  {traceNodeKey && traceNodeRec?.title && traceNodeRec.title !== traceNodeKey && (
                    <code className="zf-inline-code">{traceNodeKey}</code>
                  )}
                </div>
                {traceNodeRec && (
                  <StatusBadge
                    status={traceDisplayStatus ?? traceNodeRec.status}
                  />
                )}
              </div>

              <div className="zf-trace-meta-row">
                <div className="zf-trace-meta-left">
                  {traceLatestSession && (
                    <Badge variant="neutral" mono>
                      {traceLatestSession.run_id}
                    </Badge>
                  )}
                  <Badge variant="neutral">Read-Only</Badge>
                </div>

                <div className="zf-trace-meta-right">
                  {traceParentWorkflow && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title={`打开所属工作流「${traceParentWorkflow.title}」的编排 Agent 轨迹`}
                      onClick={() => openNodeTraceTab(traceParentWorkflow.node_key)}
                    >
                      <Bot size={11} /> 所属编排
                    </Button>
                  )}
                  {traceNodeRec?.kind === "workflow" && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title="在主对话栏展开查看该工作流编排 Agent 会话轨迹"
                      onClick={() => setCenterOrchKey(traceNodeRec.node_key)}
                    >
                      <Maximize2 size={11} /> 主栏查看
                    </Button>
                  )}
                  {traceNodeRec &&
                    (traceNodeRec.kind === "workflow" || traceNodeRec.is_dynamic) &&
                    (traceHasChildren || traceNodeRec.is_dynamic) && (
                      <Button
                        variant="ghost"
                        size="xs"
                        title="在运行画布中定位该节点内部拓扑"
                        onClick={() => {
                          setTopoScopeKey(traceNodeRec.node_key);
                          openCoreBrowserTab("canvas");
                        }}
                      >
                        <FolderTree size={11} /> 定位内部拓扑
                      </Button>
                    )}
                  {canStopTraceNode && traceNodeKey && (
                    <Button
                      variant="danger"
                      size="xs"
                      onClick={() => handleInterruptNode(traceNodeKey)}
                    >
                      <Square size={10} fill="currentColor" /> 停止
                    </Button>
                  )}
                </div>
              </div>
            </div>

            <MessagesTimeline
              items={traceMessages}
              liveTurn={traceLiveTurn}
              emptyTitle={
                traceNodeRec?.kind === "workflow"
                  ? "该工作流节点的编排 Agent 暂无轨迹"
                  : "暂无轨迹"
              }
              workspaceId={workspaceId}
              flowId={flowId}
              runtimeConfigs={runtimeConfigs}
              readOnly
            />
          </div>
        );
      }

      case "artifacts":
        return (
          <ArtifactsBrowserPane
            nodes={detail.nodes}
            nodeDisplayStatuses={nodeDisplayStatusMap}
            groupedArtifacts={groupedArtifacts}
            onOpenArtifact={(rec, mode) => openArtifactBrowserTab(rec, mode)}
            onJumpToNodeTrace={(nodeKey) => openNodeTraceTab(nodeKey)}
          />
        );

      case "artifact": {
        const group = groupedArtifacts.find((g) => g.artifactKey === tabItem.artifactKey);
        const rec =
          group?.versions.find((v) => v.version === tabItem.version) ?? group?.latest ?? null;
        if (!group || !rec) {
          return (
            <div className="zf-browser-empty-wrap">
              <EmptyState title="交付件不存在或已被移除" />
            </div>
          );
        }
        return (
          <div className="zf-browser-artifact-wrap">
            <ArtifactPreview
              workspaceId={workspaceId}
              flowId={flowId}
              artifact={rec}
              allVersions={group.versions}
              onSelectVersion={(nextRec) =>
                setBrowserTabs((prev) =>
                  prev.map((t) =>
                    t.id === tabItem.id ? { ...t, version: nextRec.version } : t
                  )
                )
              }
              initialMode={tabItem.initialMode ?? "preview"}
              onBack={() => openCoreBrowserTab("artifacts")}
              onExpand={() =>
                setArtifactModalTarget({
                  artifactKey: rec.artifact_key,
                  version: rec.version,
                  mode: tabItem.initialMode ?? "preview",
                })
              }
            />
          </div>
        );
      }

      case "files":
        return (
          <WorkspaceFileTreePane
            key={activeWorkspace?.root_path ?? "empty"}
            rootPath={activeWorkspace?.root_path ?? ""}
            workspaceName={activeWorkspace?.name ?? "workspace"}
            activeFilePath={
              browserTabs.find((t) => t.id === activeBrowserTabId)?.filePath ?? null
            }
            onOpenFile={openWorkspaceFileTab}
          />
        );

      case "file":
        return (
          <WorkspaceFileViewerPane
            filePath={tabItem.filePath ?? ""}
            relPath={tabItem.relPath ?? tabItem.title}
            workspaceName={activeWorkspace?.name ?? "workspace"}
          />
        );

      case "terminal":
        return (
          <WorkspaceTerminalPane
            sessionId={tabItem.sessionId ?? `term:${flowId}:1`}
            initialCwd={activeWorkspace?.root_path ?? ""}
            isActive={isVisible && browserOpen && tabActive}
            onNewTerminal={handleAddTerminalTab}
          />
        );

      case "newtab": {
        const traceNodes = [...workflowNodes, ...taskNodes].map((n) => ({
          nodeKey: n.node_key,
          title: n.title || n.node_key,
          kind: n.kind,
          status: nodeDisplayStatusMap[n.node_key] ?? n.status,
          isLive:
            n.kind === "workflow"
              ? hasActiveInSubtree(n.node_key, detail)
              : detail.active_nodes.includes(n.node_key) ||
                LIVE_TRANSIENT_NODE_STATUSES.has(n.status),
        }));
        return (
          <BrowserNewTabPane
            rootPath={activeWorkspace?.root_path ?? ""}
            artifactCount={groupedArtifacts.length}
            traceNodes={traceNodes}
            onOpenCoreTab={(kind) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "core", kind })
            }
            onOpenTraceNode={(nodeKey) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "trace", nodeKey })
            }
            onOpenFile={(filePath, relPath) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "file", filePath, relPath })
            }
          />
        );
      }
    }
  };

  const showChatPane = !browserOpen || !browserMaximized;

  return (
    <div
      ref={splitContainerRef}
      className={`zf-flow-shell ${isResizingRight ? "is-resizing" : ""}`.trim()}
    >
      {/* 将原双层顶栏（会话信息 + 内容浏览器标签栏）统一上移融入窗口顶栏 */}
      <TitlebarPortal active={isVisible}>
        <div className="zf-titlebar-flow-bar" data-tauri-drag-region>
          {showChatPane && (
            <div className="zf-titlebar-flow-chat" data-tauri-drag-region>
              <HorizontalScrollStrip
                className="zf-titlebar-flow-chat-strip"
                trackClassName="zf-titlebar-flow-chat-track"
                ariaLabel="会话顶栏状态栏"
              >
                <div className="zf-flow-chat-header-left" data-tauri-drag-region>
                  <Workflow
                    size={15}
                    strokeWidth={1.5}
                    style={{ flexShrink: 0, color: "var(--zf-text-secondary)" }}
                  />
                  <strong
                    className="zf-truncate zf-flow-chat-title"
                    title={`${detail.flow.workflow_name} (${detail.flow.flow_id})`}
                  >
                    {detail.flow.workflow_name}
                  </strong>
                  <StatusBadge status={flowDisplayStatus} />
                  {workflowNodes.length > 0 && (
                    <div className="zf-flow-orch-select">
                      <Select
                        size="sm"
                        aria-label="切换编排 Agent 会话"
                        value={centerOrchKey ?? ""}
                        onChange={(e) => setCenterOrchKey(e.target.value || null)}
                      >
                        <option value="">总编排</option>
                        {workflowNodes.map((wf) => {
                          const live = hasActiveInSubtree(wf.node_key, detail);
                          return (
                            <option key={wf.node_key} value={wf.node_key}>
                              {live ? "● " : ""}
                              {wf.title}
                            </option>
                          );
                        })}
                      </Select>
                    </div>
                  )}
                  <button
                    type="button"
                    className={`zf-ops-autonomy-pill is-${flowResilienceState.autonomy}`}
                    title="运行策略"
                    onClick={openResilienceModal}
                  >
                    {flowResilienceState.autonomy === "unattended_overnight" ? (
                      <Moon size={11} strokeWidth={1.5} />
                    ) : (
                      <Shield size={11} strokeWidth={1.5} />
                    )}
                    <span>
                      {flowResilienceState.autonomy === "strict"
                        ? "严控"
                        : flowResilienceState.autonomy === "unattended_overnight"
                        ? "过夜"
                        : "标准"}
                    </span>
                  </button>
                  <span
                    className="zf-mono zf-tabular zf-text-xs zf-text-muted"
                    style={{ whiteSpace: "nowrap", flexShrink: 0 }}
                  >
                    {completedWorkCount}/{workNodes.length}
                  </span>
                  {detail.flow.total_reworks > 0 && (
                    <Badge variant="warn" className="zf-tabular">
                      返工 {detail.flow.total_reworks}
                    </Badge>
                  )}
                  {pendingApprovalCount > 0 && (
                    <button
                      type="button"
                      className="zf-flow-approval-pill"
                      onClick={onOpenApprovals}
                    >
                      <AlertTriangle size={11} strokeWidth={1.5} /> {pendingApprovalCount} 待审
                    </button>
                  )}
                </div>
              </HorizontalScrollStrip>

              <div className="zf-flow-chat-header-right" data-tauri-drag-region>
                <Button
                  variant="ghost"
                  size="xs"
                  title="导出为可复用模板"
                  onClick={openPlaybookModal}
                >
                  <BookMarked size={13} strokeWidth={1.5} /> 导出
                </Button>
                {interruptedNodes.length > 0 && (
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={recovering}
                    onClick={() => void handleRecoverFlow()}
                  >
                    <RotateCcw size={12} strokeWidth={1.5} className={recovering ? "zf-spin" : ""} />
                    {recovering ? "恢复中..." : `恢复 (${interruptedNodes.length})`}
                  </Button>
                )}
                {!browserOpen && (
                  <Button
                    variant="ghost"
                    size="icon"
                    title="打开右侧内容浏览器"
                    aria-label="打开右侧内容浏览器"
                    onClick={() => {
                      setBrowserOpen(true);
                      if (browserTabs.length === 0) {
                        setBrowserTabs(createDefaultBrowserTabs());
                        setActiveBrowserTabId("core:canvas");
                      }
                    }}
                  >
                    <PanelRightOpen size={14} strokeWidth={1.6} />
                  </Button>
                )}
              </div>
            </div>
          )}

          {browserOpen && (
            <div
              className="zf-titlebar-flow-browser"
              data-tauri-drag-region
              style={
                browserMaximized
                  ? { flex: "1 1 0", minWidth: 0 }
                  : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
              }
            >
              <ContentBrowserTabBar
                tabs={browserTabs}
                activeTabId={activeBrowserTabId}
                maximized={browserMaximized}
                onActivateTab={handleActivateBrowserTab}
                onCloseTab={handleCloseBrowserTab}
                onCloseOtherTabs={handleCloseOtherBrowserTabs}
                onCloseRightTabs={handleCloseRightBrowserTabs}
                onAddNewTab={handleAddBrowserNewTab}
                onToggleMaximize={() => setBrowserMaximized((prev) => !prev)}
                onCollapse={() => {
                  setBrowserMaximized(false);
                  setBrowserOpen(false);
                }}
              />
            </div>
          )}
        </div>
      </TitlebarPortal>

      {/* 中栏：编排对话主区域（顶部信息已融入窗口顶栏） */}
      {showChatPane && (
        <section className="zf-flow-chat-pane" aria-label="编排对话">
          <div className="zf-flow-chat-body">{renderChatPaneBody()}</div>
        </section>
      )}

      {/* 极细发丝线拖拽分隔条 */}
      {browserOpen && !browserMaximized && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="调整对话区与内容浏览器宽度"
          aria-valuenow={effectiveRightPaneWidth}
          aria-valuemin={MIN_RIGHT_PANE_WIDTH}
          tabIndex={0}
          title="拖拽调整宽度（双击重置）"
          className={`zf-split-resizer ${isResizingRight ? "is-dragging" : ""}`.trim()}
          onPointerDown={handleStartRightResize}
          onDoubleClick={() => setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH)}
          onKeyDown={handleRightResizerKeyDown}
        />
      )}

      {/* 右栏：内容浏览器主体（标签栏已融入窗口顶栏） */}
      {browserOpen && (
        <div
          className="zf-flow-browser-wrap"
          style={
            browserMaximized
              ? { flex: "1 1 0", width: "100%" }
              : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
          }
        >
          <ContentBrowserPane
            hideTabBar
            tabs={browserTabs}
            activeTabId={activeBrowserTabId}
            maximized={browserMaximized}
            onActivateTab={handleActivateBrowserTab}
            onCloseTab={handleCloseBrowserTab}
            onCloseOtherTabs={handleCloseOtherBrowserTabs}
            onCloseRightTabs={handleCloseRightBrowserTabs}
            onAddNewTab={handleAddBrowserNewTab}
            onToggleMaximize={() => setBrowserMaximized((prev) => !prev)}
            onCollapse={() => {
              setBrowserMaximized(false);
              setBrowserOpen(false);
            }}
            renderTabContent={(tabItem, tabActive) =>
              renderBrowserTabContent(tabItem, tabActive)
            }
          />
        </div>
      )}

      {/* 交付件弹窗放大预览 */}
      <Modal
        open={Boolean(artifactModalTarget && modalArtifactRecord)}
        onClose={() => setArtifactModalTarget(null)}
        title={
          modalArtifactRecord
            ? `交付件预览 · ${modalArtifactRecord.artifact_key}`
            : "交付件预览"
        }
        subtitle={
          modalArtifactRecord
            ? `${modalArtifactRecord.relative_path} · v${modalArtifactRecord.version} · ${formatBytes(modalArtifactRecord.size_bytes)}`
            : undefined
        }
        size="xl"
      >
        {modalArtifactRecord && modalArtifactGroup && (
          <ArtifactPreview
            workspaceId={workspaceId}
            flowId={flowId}
            artifact={modalArtifactRecord}
            allVersions={modalArtifactGroup.versions}
            onSelectVersion={(rec) =>
              setArtifactModalTarget((prev) => ({
                artifactKey: rec.artifact_key,
                version: rec.version,
                mode: prev?.mode ?? "preview",
              }))
            }
            initialMode={artifactModalTarget?.mode ?? "preview"}
            expanded
          />
        )}
      </Modal>
      {/* 运行态就地侧滑编辑 Agent 抽屉 */}
      <InlineAgentDrawer
        open={agentDrawer.open}
        mode={agentDrawer.mode}
        sourceAgent={agentDrawer.agent}
        runtimeConfigs={runtimeConfigs}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setAgentDrawer((prev) => ({ ...prev, open: false }))}
        onSaved={(_saved, nextAgents) => {
          onAgentsUpdated?.(nextAgents);
          void loadAll();
        }}
      />

      {/* 运行策略 Modal */}
      <Modal
        open={resilienceModalOpen}
        onClose={() => setResilienceModalOpen(false)}
        title="运行策略"
        subtitle="保存后立即生效"
        footer={
          <>
            <Button variant="ghost" size="md" onClick={() => setResilienceModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={savingResilience}
              onClick={() => void handleSaveResilience()}
            >
              <Save size={14} strokeWidth={1.5} /> {savingResilience ? "保存中..." : "保存"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="介入档位">
            <SegmentedControl<AutonomyProfile>
              fullWidth
              value={editAutonomy}
              onChange={(next) => {
                setEditAutonomy(next);
                if (next === "unattended_overnight" && editMaxRetries < 2) {
                  setEditMaxRetries(2);
                } else if (next === "strict") {
                  setEditMaxRetries(0);
                }
              }}
              options={[
                { value: "strict", label: "严控" },
                { value: "standard", label: "标准" },
                { value: "unattended_overnight", label: "过夜无人值守" },
              ]}
            />
          </Field>

          <div className="zf-config-hint-banner">
            {editAutonomy === "strict" && "所有门禁均需人工确认，关闭自动重试与模型降级。"}
            {editAutonomy === "standard" && "保留关键门禁，超时或异常时按策略自动重试。"}
            {editAutonomy === "unattended_overnight" && "自动展开动态计划，启用重试与降级，阻塞时推送外部告警。"}
          </div>

          <div className="zf-form-grid-2">
            <Field label="最大自动重试">
              <Input
                type="number"
                min={0}
                max={10}
                value={String(editMaxRetries)}
                onChange={(e) => setEditMaxRetries(Number(e.target.value))}
              />
            </Field>
            <Field label="退避间隔（秒）">
              <Input
                type="number"
                min={0}
                max={300}
                value={String(editBackoffSecs)}
                onChange={(e) => setEditBackoffSecs(Number(e.target.value))}
              />
            </Field>
          </div>

          <Field label="备用降级链" hint="逗号分隔">
            <Input
              value={editFallbackChain}
              onChange={(e) => setEditFallbackChain(e.target.value)}
              placeholder="codex:o3, claude-code:claude-sonnet-4"
            />
          </Field>

          <Checkbox
            checked={editNotifyBlocker}
            onChange={setEditNotifyBlocker}
            label="阻塞或失败时推送告警"
          />
        </div>
      </Modal>

      {/* 导出模板 Modal */}
      <Modal
        open={playbookModalOpen}
        onClose={() => setPlaybookModalOpen(false)}
        title="导出为模板"
        subtitle={detail.flow.flow_id}
        footer={
          <>
            <Button variant="ghost" size="md" onClick={() => setPlaybookModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={exportingPlaybook || !pbId.trim() || !pbName.trim()}
              onClick={() => void handleExportPlaybook()}
            >
              <BookMarked size={14} strokeWidth={1.5} />{" "}
              {exportingPlaybook ? "导出中..." : "导出并在工坊打开"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div className="zf-form-grid-2">
            <Field label="模板 ID">
              <Input
                value={pbId}
                onChange={(e) => setPbId(e.target.value)}
                placeholder="my-delivery-playbook"
              />
            </Field>
            <Field label="版本">
              <Input
                value={pbVersion}
                onChange={(e) => setPbVersion(e.target.value)}
                placeholder="1.0.0"
              />
            </Field>
          </div>
          <Field label="名称">
            <Input
              value={pbName}
              onChange={(e) => setPbName(e.target.value)}
              placeholder="微服务交付模板"
            />
          </Field>
          <Field label="说明">
            <Textarea
              rows={2}
              value={pbDesc}
              onChange={(e) => setPbDesc(e.target.value)}
              placeholder="适用场景"
            />
          </Field>
          <Field label="标签" hint="逗号分隔">
            <Input
              value={pbTags}
              onChange={(e) => setPbTags(e.target.value)}
              placeholder="playbook, rust"
            />
          </Field>
          <Checkbox
            checked={pbIncludePatches}
            onChange={setPbIncludePatches}
            label="包含运行期新增节点与覆写配置"
          />
          <Checkbox
            checked={pbPublishMarket}
            onChange={setPbPublishMarket}
            label="同步发布到资产集市"
          />
        </div>
      </Modal>
    </div>
  );
}

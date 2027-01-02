import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type PointerEvent as ReactPointerEvent, type ReactNode } from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  ArrowLeft,
  BookMarked,
  Bot,
  Copy,
  FolderTree,
  Maximize2,
  Moon,
  PanelRightOpen,
  Puzzle,
  RotateCcw,
  Save,
  Shield,
  Square,
  Workflow,
} from "lucide-react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { subscribeHostEvent, useHostStore } from "../stores/hostStore";
import { HostConnectionBanner } from "../components/remote/HostConnectionBanner";
import { FlowDetailLoadingSheet } from "../components/flow/FlowDetailLoadingSheet";
import { PortsForwardPopover } from "../components/remote/PortsForwardPopover";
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
import { PluginSlotHost } from "../components/plugins";
import { InlineAgentDrawer } from "../components/config/InlineAgentDrawer";
import { useRegisterQuoteToChatHandler } from "../components/context-menu";
import { ChatComposer, type QuotedInsertionPayload } from "../components/chat/ChatComposer";
import { InlineApprovalDock } from "../components/chat/InlineApprovalDock";
import { MessagesTimeline } from "../components/chat/MessagesTimeline";
import { RewindConfirmModal } from "../components/chat/RewindConfirmModal";
import { shouldAutoDrainQueuedMessages } from "../components/chat/runtimeV3Capabilities";
import { SideQuestionPopover } from "../components/chat/SideQuestionPopover";
import { SubagentDetailDrawer } from "../components/chat/SubagentDetailDrawer";
import { TurnDiffSheet } from "../components/chat/TurnDiffSheet";
import { useFlowRuntimeV3Actions } from "../components/chat/useFlowRuntimeV3Actions";
import { useFlowSubagents } from "../components/chat/useFlowSubagents";
import {
  deriveLastActiveRuntimeId,
  latestTranscriptId,
  mergeOptimisticHumanMessage,
  type ChatAttachment,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
import { isSkillReloadCommand } from "../components/chat/composerSlashSearch";
import { useFlowModelAndSlash } from "../components/chat/useFlowModelAndSlash";
import {
  clearAllLiveTurns,
  clearOptimisticHuman,
  clearOrchestratorLiveTurn,
  getFlowSessionSnapshot,
  makeFlowSessionKey,
  pruneSubagentLiveTurns,
  setCachedMessages,
  setFlowBusy,
  setFlowRuntimeOptionsState,
  setFlowSending,
  setOptimisticHuman as storeSetOptimisticHuman,
  setOrchestratorLiveTurn,
  setQueuedMessages as storeSetQueuedMessages,
  storeClearQueuedMessages,
  storeSetQueueHeld,
  useFlowRuntimeSelection,
  useFlowSession,
} from "../components/chat/flowSessionStore";
import { FlowTopologyGraph } from "../components/flow/FlowTopologyGraph";
import {
  extractWorkflowOrchestrationMode,
  getOrchestrationModeLabel,
} from "../components/flow/FlowLaunchForm";
import {
  WorktreeSessionBadge,
  WorktreeSessionBanner,
} from "../components/worktree/WorktreeSessionBadge";
import {
  Badge,
  Button,
  Checkbox,
  EmptyState,
  Field,
  Input,
  Modal,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  SheetSplitResizer,
  StatusBadge,
  Textarea,
  HorizontalScrollStrip,
  resolveFlowDisplayStatus,
  resolveNodeDisplayStatus,
  toast,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  type AgentProfile,
  type ApprovalVerdict,
  type ArtifactVersionRecord,
  type AutonomyProfile,
  type ChatAttachmentUpload,
  type ExecutePluginCommandResult,
  type FlowDetail,
  type FlowRecord,
  type GraphPatchTx,
  type HandoffStrategy,
  type HostId,
  type IndexedCommand,
  type IndexedUiSlot,
  type NodeOverrideInput,
  type ResiliencePolicy,
  type RuntimeView,
  type SharedMcpServer,
  type SharedSkill,
  type SlashCommandDescriptor,
  type TranscriptItemRecord,
  type WorkspaceRecord,
} from "../types";
import { resolveAgentProfile } from "../components/studio/studioModel";

interface Props {
  leadingSlot?: ReactNode;
  /** 所属主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)` 并按复合键隔离会话实时态） */
  hostId?: HostId;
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
  onOpenRemoteSettings?: () => void;
  onAgentsUpdated?: (next: AgentProfile[]) => void;
  onFlowForked?: (flow: FlowRecord, hostId: HostId) => void;
  onOpenPlaybookInStudio?: (workflowYaml: string, publishedEntryKey?: string | null) => void;
  /** 会话绑定的 Worktree 状态或目录发生变更时通知外层刷新侧栏与列表 */
  onWorktreeChanged?: () => void;
}

import {
  DEFAULT_RIGHT_PANE_WIDTH,
  LIVE_TRANSIENT_NODE_STATUSES,
  MIN_CENTER_PANE_WIDTH,
  MIN_RIGHT_PANE_WIDTH,
  RESIZER_SIZE,
  RIGHT_PANE_WIDTH_STORAGE_KEY,
  clamp,
  computeEffectiveRightPaneWidth,
  formatBytes,
  hasActiveInSubtree,
  loadStoredRightPaneWidth,
  pickDefaultSelectedNodeKey,
} from "../components/flow/flowDetailHelpers";

export function FlowDetailView({
  leadingSlot,
  hostId = LOCAL_HOST_ID,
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
  onOpenRemoteSettings,
  onAgentsUpdated,
  onFlowForked,
  onOpenPlaybookInStudio,
  onWorktreeChanged,
}: Props) {
  const { t } = useI18n();
  const sessionKey = useMemo(() => makeFlowSessionKey(hostId, flowId), [hostId, flowId]);
  const hostApi = useMemo(() => api.forHost(hostId), [hostId]);
  const { statuses: hostStatuses } = useHostStore();
  const hostPhase =
    hostId === LOCAL_HOST_ID ? "connected" : hostStatuses[hostId]?.phase ?? "disconnected";
  const prevHostPhaseRef = useRef(hostPhase);
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [recovering, setRecovering] = useState(false);
  const [agentDrawer, setAgentDrawer] = useState<{
    open: boolean;
    mode: "edit" | "create" | "clone";
    agent: AgentProfile | null;
  }>({ open: false, mode: "edit", agent: null });
  const [topoScopeKey, setTopoScopeKey] = useState<string | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [centerOrchKey, setCenterOrchKey] = useState<string | null>(null);
  // 从全局会话存储按复合键订阅本会话实时态，切换主机/工作流期间不丢失后台流式内容与排队消息
  const sessionSnap = useFlowSession(sessionKey);
  const liveTurn = sessionSnap.orchestratorLiveTurn;
  const liveSubTurns = sessionSnap.subagentLiveTurns;
  const optimisticHumanEntry = sessionSnap.optimisticHuman;
  const isSending = sessionSnap.sending;
  const queuedMessages = sessionSnap.queuedMessages;
  const queueHeld = sessionSnap.queueHeld;

  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>(
    () => getFlowSessionSnapshot(sessionKey).cachedMessages
  );
  const subagents = useFlowSubagents({ hostId, flowId, sessionKey, hostPhase });
  const [centerOrchMessages, setCenterOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [subMessagesByNode, setSubMessagesByNode] = useState<
    Record<string, TranscriptItemRecord[]>
  >({});
  const [restoredDraft, setRestoredDraft] = useState<{
    id: number;
    text: string;
    attachments: ChatAttachment[];
  } | null>(null);
  const [quotedInsertion, setQuotedInsertion] = useState<QuotedInsertionPayload | null>(null);
  const {
    runtimeChoice,
    modelChoice,
    effortChoice,
    selectModel,
    selectEffort,
  } = useFlowRuntimeSelection({
    flowId: sessionKey,
    runtimeConfigs,
    messages: sessionSnap.cachedMessages,
    messagesLoaded: sessionSnap.messagesLoaded,
    inputsJson: detail?.flow.flow_id === flowId ? detail.flow.inputs_json : undefined,
    preferCodexOrClaude: true,
  });
  const [handoffMode, setHandoffMode] = useState<HandoffStrategy>("auto");
  const lastActiveRuntimeId = useMemo(
    () => deriveLastActiveRuntimeId(orchMessages),
    [orchMessages]
  );
  const willSwitchRuntime = Boolean(
    lastActiveRuntimeId && runtimeChoice && lastActiveRuntimeId !== runtimeChoice
  );
  useEffect(() => {
    setHandoffMode("auto");
  }, [sessionKey, willSwitchRuntime]);
  const [providerCommands, setProviderCommands] = useState<SlashCommandDescriptor[]>([]);
  const [providerCommandsLoading, setProviderCommandsLoading] = useState<boolean>(false);
  const [pluginCommands, setPluginCommands] = useState<IndexedCommand[]>([]);
  const [pluginDrawerSlots, setPluginDrawerSlots] = useState<IndexedUiSlot[]>([]);
  const pluginExtReqSeqRef = useRef(0);
  const [pluginCmdResult, setPluginCmdResult] = useState<ExecutePluginCommandResult | null>(null);
  const [sharedSkills, setSharedSkills] = useState<SharedSkill[]>([]);
  const isTurnBusyForHook = Boolean(liveTurn) || Boolean(detail?.orchestrator_busy) || isSending;
  const openArtifactsForSlashRef = useRef<() => void>(() => {});
  const openTurnDiffForSlashRef = useRef<() => void>(() => {});
  const composerAnchorRef = useRef<HTMLDivElement | null>(null);
  const loadAllRef = useRef<() => Promise<void>>(async () => {});
  const sendChatRef = useRef<(payload: { text: string; attachments: ChatAttachment[] }) => Promise<void>>(async () => {});
  const v3Actions = useFlowRuntimeV3Actions({
    hostId, hostApi, hostPhase, workspaceId, flowId, sessionKey,
    runtimeConfigs, runtimeChoice, sessionSnap, isBusy: isTurnBusyForHook,
    onReloadSession: () => loadAllRef.current(),
    onRestoreDraft: setRestoredDraft,
    onResendEdited: (payload) => sendChatRef.current(payload),
    onFlowForked,
  });
  const {
    modelOptionPreferences,
    mergedProviderCommands,
    handleCommitRuntimeOptions,
    executeSlashWithPriority,
    guardPromoteQueuedToSteer,
  } = useFlowModelAndSlash({
    hostId,
    hostApi,
    workspaceId,
    flowId,
    sessionKey,
    runtimeChoice,
    modelChoice,
    flowScope: "workflow",
    probedCommands: providerCommands,
    pluginCommands,
    isBusy: isTurnBusyForHook,
    capabilities: v3Actions.activeCapabilities,
    hasNativeSession: sessionSnap.hasNativeSession,
    hasTurnDiffs: sessionSnap.turnDiffs.length > 0,
    onPluginCommandResult: setPluginCmdResult,
    onOpenArtifacts: () => openArtifactsForSlashRef.current(),
    onCompactSession: v3Actions.handleCompactSession,
    onOpenSideQuestion: v3Actions.openSideQuestion,
    onOpenTurnDiff: () => openTurnDiffForSlashRef.current(),
    onBeforeExecutePlugin: () => Boolean(detailRef.current),
  });

  useEffect(() => {
    let cancelled = false;
    const refreshPluginExtensions = () => {
      const seq = ++pluginExtReqSeqRef.current;
      void hostApi
        .listPluginCommands()
        .then((cmds) => {
          if (!cancelled && seq === pluginExtReqSeqRef.current) {
            setPluginCommands(cmds);
          }
        })
        .catch(() => {});
      void hostApi
        .listPluginUiSlots("drawer-tab")
        .then((slots) => {
          if (!cancelled && seq === pluginExtReqSeqRef.current) {
            setPluginDrawerSlots(slots);
          }
        })
        .catch(() => {});
    };
    refreshPluginExtensions();
    const unlisten = subscribeHostEvent("zeroflow://plugins-changed", (envelope) => {
      if (!cancelled && envelope.host_id === hostId) {
        refreshPluginExtensions();
      }
    });
    return () => {
      cancelled = true;
      pluginExtReqSeqRef.current += 1;
      unlisten();
    };
  }, [hostApi, hostId]);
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
  const activeSessionKeyRef = useRef<string>(sessionKey);
  const loadSeqRef = useRef<number>(0);
  const detailRef = useRef<FlowDetail | null>(null);
  const prevBusyRef = useRef(false);
  const stoppingRef = useRef(false);

  useEffect(() => {
    activeSessionKeyRef.current = sessionKey;
  }, [sessionKey]);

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

  // 打开或聚焦核心内容浏览器标签（画布 / 交付件 / 变更 / 文件 / 终端）
  const openCoreBrowserTab = useCallback(
    (kind: "canvas" | "artifacts" | "diff" | "files" | "terminal") => {
      if (kind === "diff") {
        if (!v3Actions.canShowTurnDiff) return;
        void v3Actions.refreshTurnDiffs(false);
      }
      const id = `core:${kind}`;
      const titleMap: Record<typeof kind, string> = {
        canvas: "画布",
        artifacts: "交付件",
        diff: t("runtimeV3.turnDiff.tabLabel"),
        files: "文件",
        terminal: "终端",
      };
      setBrowserOpen(true);
      setBrowserTabs((prev) => {
        if (prev.some((t) => t.id === id)) return prev;
        const created: ContentBrowserTab =
          kind === "terminal"
            ? { id, kind, title: titleMap[kind], sessionId: `term:${hostId}:${flowId}:1` }
            : kind === "artifacts"
            ? { id, kind, title: titleMap[kind], count: getArtifactGroupCount() }
            : kind === "diff"
            ? { id, kind, title: titleMap[kind], count: v3Actions.latestTurnDiffFileCount }
            : { id, kind, title: titleMap[kind] };
        return [...prev, created];
      });
      setActiveBrowserTabId(id);
    },
    [hostId, flowId, getArtifactGroupCount, t, v3Actions.canShowTurnDiff, v3Actions.latestTurnDiffFileCount, v3Actions.refreshTurnDiffs]
  );
  openArtifactsForSlashRef.current = () => openCoreBrowserTab("artifacts");
  openTurnDiffForSlashRef.current = () => openCoreBrowserTab("diff");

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
          void hostApi.ptyClose(target.sessionId).catch(() => {});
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
    [hostApi, activeBrowserTabId]
  );

  const handleCloseOtherBrowserTabs = useCallback(
    (keepTabId: string) => {
      setBrowserTabs((prev) => {
        const target = prev.find((t) => t.id === keepTabId);
        if (!target) return prev;
        for (const tab of prev) {
          if (tab.id !== keepTabId && tab.kind === "terminal" && tab.sessionId) {
            void hostApi.ptyClose(tab.sessionId).catch(() => {});
          }
        }
        return [target];
      });
      setActiveBrowserTabId(keepTabId);
    },
    [hostApi]
  );

  const handleCloseRightBrowserTabs = useCallback(
    (anchorTabId: string) => {
      setBrowserTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === anchorTabId);
        if (idx < 0 || idx >= prev.length - 1) return prev;
        const removed = prev.slice(idx + 1);
        for (const tab of removed) {
          if (tab.kind === "terminal" && tab.sessionId) {
            void hostApi.ptyClose(tab.sessionId).catch(() => {});
          }
        }
        const next = prev.slice(0, idx + 1);
        if (removed.some((t) => t.id === activeBrowserTabId)) {
          setActiveBrowserTabId(anchorTabId);
        }
        return next;
      });
    },
    [hostApi, activeBrowserTabId]
  );

  const handleAddBrowserNewTab = useCallback(() => {
    const id = `newtab:${newTabSeqRef.current++}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [...prev, { id, kind: "newtab", title: "新标签页" }]);
    setActiveBrowserTabId(id);
  }, []);

  const handleAddTerminalTab = useCallback(() => {
    const num = termSeqRef.current++;
    const id = `term:${hostId}:${flowId}:${num}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [
      ...prev,
      { id, kind: "terminal", title: `终端 ${num}`, sessionId: id },
    ]);
    setActiveBrowserTabId(id);
  }, [hostId, flowId]);

  // 将“新标签页”原地替换为选中的面板、节点轨迹、插件扩展面板或文件
  const replaceNewTabOrOpen = useCallback(
    (
      newTabId: string,
      target:
        | { mode: "core"; kind: "canvas" | "artifacts" | "diff" | "files" | "terminal" }
        | { mode: "trace"; nodeKey: string }
        | { mode: "file"; filePath: string; relPath: string }
        | { mode: "plugin"; pluginName: string; slotId: string; title: string }
    ) => {
      if (target.mode === "core") {
        if (target.kind === "diff") {
          if (!v3Actions.canShowTurnDiff) return;
          void v3Actions.refreshTurnDiffs(false);
        }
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
          diff: t("runtimeV3.turnDiff.tabLabel"),
          files: "文件",
          terminal: "终端",
        };
        const created: ContentBrowserTab =
          target.kind === "terminal"
            ? {
                id: existingId,
                kind: "terminal",
                title: titleMap[target.kind],
                sessionId: `term:${hostId}:${flowId}:${termSeqRef.current++}`,
              }
            : target.kind === "artifacts"
            ? {
                id: existingId,
                kind: "artifacts",
                title: titleMap[target.kind],
                count: getArtifactGroupCount(),
              }
            : target.kind === "diff"
            ? {
                id: existingId,
                kind: "diff",
                title: titleMap[target.kind],
                count: v3Actions.latestTurnDiffFileCount,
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

      if (target.mode === "plugin") {
        const pluginTabId = `plugin:${target.pluginName}:${target.slotId}`;
        const hasPlugin = browserTabs.some((t) => t.id === pluginTabId);
        if (hasPlugin) {
          setBrowserTabs((prev) => prev.filter((t) => t.id !== newTabId));
          setActiveBrowserTabId(pluginTabId);
          return;
        }
        setBrowserTabs((prev) =>
          prev.map((t) =>
            t.id === newTabId
              ? {
                  id: pluginTabId,
                  kind: "plugin",
                  title: target.title,
                  pluginName: target.pluginName,
                  pluginSlotId: target.slotId,
                }
              : t
          )
        );
        setActiveBrowserTabId(pluginTabId);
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
    [browserTabs, hostId, flowId, getArtifactGroupCount, t, v3Actions.canShowTurnDiff, v3Actions.latestTurnDiffFileCount, v3Actions.refreshTurnDiffs]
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

  // 支持从总览或收件箱直跳具体节点轨迹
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

  // 切换主机或会话时重置本视图临时 UI 状态（保留后台会话在 flowSessionStore 中的实时流式内容与排队消息）
  useEffect(() => {
    loadSeqRef.current += 1;
    detailRef.current = null;
    setDetail(null);
    setOrchMessages(getFlowSessionSnapshot(sessionKey).cachedMessages);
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
  }, [sessionKey]);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
    };
  }, []);

  const loadRuntimeCommands = useCallback(
    async (rtId: string, forceRefresh = false) => {
      if (!workspaceId || !rtId) {
        setProviderCommands([]);
        return;
      }
      setProviderCommandsLoading(true);
      try {
        const res = await hostApi.probeRuntimeCommands(workspaceId, rtId, forceRefresh);
        if (activeSessionKeyRef.current !== sessionKey) return;
        setProviderCommands(res.commands ?? []);
      } catch {
        if (activeSessionKeyRef.current !== sessionKey) return;
        const fallback =
          runtimeConfigs.find((r) => r.runtime_id === rtId)?.scan?.slash_commands ?? [];
        setProviderCommands(fallback);
      } finally {
        if (activeSessionKeyRef.current === sessionKey) {
          setProviderCommandsLoading(false);
        }
      }
    },
    [hostApi, sessionKey, workspaceId, runtimeConfigs]
  );

  useEffect(() => {
    let cancelled = false;
    void hostApi
      .listSharedSkills()
      .then((skills) => {
        if (!cancelled) setSharedSkills(skills);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [hostApi, workspaceId]);

  useEffect(() => {
    let cancelled = false;
    if (!workspaceId || !runtimeChoice) {
      setProviderCommands([]);
      return;
    }
    setProviderCommandsLoading(true);
    void hostApi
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
  }, [hostApi, workspaceId, runtimeChoice, runtimeConfigs]);

  const loadAll = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    const reqKey = sessionKey;
    if (!detailRef.current) {
      setLoadError(null);
    }
    try {
      const d = await hostApi.getFlowDetail(workspaceId, flowId);
      void subagents.refreshSubagents();
      void v3Actions.refreshRuntimeV3State(false);
      if (seq !== loadSeqRef.current || activeSessionKeyRef.current !== reqKey) return;
      const orch = await hostApi.listTranscripts(flowId, "orchestrator");
      if (seq !== loadSeqRef.current || activeSessionKeyRef.current !== reqKey) return;
      detailRef.current = d;
      setLoadError(null);
      setDetail(d);
      setSelectedNode((prev) => pickDefaultSelectedNodeKey(d.nodes, prev));
      setCenterOrchKey((prev) =>
        prev && d.nodes.some((n) => n.node_key === prev && n.kind === "workflow") ? prev : null
      );
      setOrchMessages(orch);
      setCachedMessages(reqKey, orch);
      setFlowRuntimeOptionsState(reqKey, {
        permissionMode: d.flow.permission_mode ?? null,
        interactionMode: d.flow.interaction_mode === "plan" ? "plan" : "default",
        extraOptions: d.flow.extra_options ?? {},
      });
      setFlowBusy(reqKey, Boolean(d.orchestrator_busy));
      if (!d.orchestrator_busy && !getFlowSessionSnapshot(reqKey).sending) {
        clearOrchestratorLiveTurn(reqKey);
      }
    } catch (err) {
      if (seq !== loadSeqRef.current || activeSessionKeyRef.current !== reqKey) return;
      if (!detailRef.current) {
        setLoadError(err instanceof Error ? err.message : String(err));
      }
    }
  }, [hostApi, sessionKey, workspaceId, flowId, subagents.refreshSubagents, v3Actions.refreshRuntimeV3State]);
  loadAllRef.current = loadAll;

  useEffect(() => {
    if (hostPhase === "connected") {
      void loadAll().catch(() => {});
    }
    const unlistenFlow = subscribeHostEvent<string>("zeroflow://flow-updated", (envelope) => {
      if (envelope.host_id !== hostId) return;
      const fid = envelope.payload;
      if (fid === flowId || fid === "*") {
        void loadAll().catch(() => {});
      }
    });
    const unlistenApproval = subscribeHostEvent<string>(
      "zeroflow://approval-updated",
      (envelope) => {
        if (envelope.host_id !== hostId) return;
        const fid = envelope.payload;
        if (fid === flowId || fid === "*") {
          void loadAll().catch(() => {});
        }
      }
    );

    const unlistenWorktree = subscribeHostEvent("zeroflow://worktree-updated", (envelope) => {
      if (envelope.host_id !== hostId) return;
      void loadAll().catch(() => {});
    });

    return () => {
      unlistenFlow();
      unlistenApproval();
      unlistenWorktree();
    };
  }, [hostId, hostPhase, workspaceId, flowId, loadAll]);

  // 远端主机从离线/重连恢复至在线时，自动补刷一次会话详情与最新消息
  useEffect(() => {
    const prev = prevHostPhaseRef.current;
    prevHostPhaseRef.current = hostPhase;
    if (hostId !== LOCAL_HOST_ID && prev !== "connected" && hostPhase === "connected") {
      void loadAll().catch(() => {});
    }
  }, [hostId, hostPhase, loadAll]);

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
          const items = await hostApi.listTranscripts(flowId, "subagent", activeTraceTabNodeKey);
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
          const items = await hostApi.listTranscripts(flowId, "subagent", centerOrchKey);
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
      pruneSubagentLiveTurns(sessionKey, (k, v) => {
        const isBooting =
          runningSessionSet.has(k) &&
          v.work_entries.length === 0 &&
          now - v.startedAt < 4000;
        return activeSet.has(k) || isBooting;
      });
    };

    void syncSubTraceAndPrune();
    return () => {
      cancelled = true;
    };
  }, [hostApi, sessionKey, flowId, activeTraceTabNodeKey, centerOrchKey, detail]);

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
      storeSetQueueHeld(sessionKey, false);
      const cleanMessage = (text || (slashCommand ?? "")).trim();
      const uploads = toAttachmentUploads(attachments);
      const anchorId = latestTranscriptId(orchMessages);
      storeSetOptimisticHuman(
        sessionKey,
        {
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
        },
        anchorId
      );
      setOrchestratorLiveTurn(sessionKey, {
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

      setFlowSending(sessionKey, true);
      const sendFlowId = flowId;
      const sendSessionKey = sessionKey;
      const sendHandoffMode: HandoffStrategy | undefined = willSwitchRuntime
        ? handoffMode
        : undefined;
      if (willSwitchRuntime) {
        setHandoffMode("auto");
      }
      try {
        await hostApi.chatOrchestrator(
          workspaceId,
          sendFlowId,
          cleanMessage,
          runtimeChoice || undefined,
          modelChoice || undefined,
          effortChoice || undefined,
          uploads,
          sendHandoffMode
        );
        setFlowSending(sendSessionKey, false);
        if (activeSessionKeyRef.current === sendSessionKey) {
          await loadAll();
          if (isSkillReloadCommand(cleanMessage) && runtimeChoice) {
            void loadRuntimeCommands(runtimeChoice, true);
          }
        }
      } catch (e) {
        setFlowSending(sendSessionKey, false);
        toast.err(String(e));
        if (activeSessionKeyRef.current === sendSessionKey) {
          try {
            await loadAll();
          } catch {
            clearOrchestratorLiveTurn(sendSessionKey);
          }
        } else {
          clearOrchestratorLiveTurn(sendSessionKey);
        }
      } finally {
        setFlowSending(sendSessionKey, false);
        clearOptimisticHuman(sendSessionKey);
        if (
          activeSessionKeyRef.current === sendSessionKey &&
          !detailRef.current?.orchestrator_busy
        ) {
          clearOrchestratorLiveTurn(sendSessionKey);
        }
      }
    },
    [
      hostApi,
      sessionKey,
      workspaceId,
      flowId,
      runtimeChoice,
      modelChoice,
      effortChoice,
      willSwitchRuntime,
      handoffMode,
      loadAll,
      loadRuntimeCommands,
      orchMessages,
    ]
  );

  // Self-healing reconciliation if streaming state (`liveTurn`) and backend busy snapshot disagree
  useEffect(() => {
    if (isSending || !detail) return;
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

  // 当前总编排轮次空闲且非 `queueHeld` 暂停态时，自动取出待发送队列中的下一条追加消息并发送
  // （不依赖 wasBusy 边沿触发，也不被后台子节点长时间阻塞，避免追加消息在状态切换瞬间卡死队列）
  useEffect(() => {
    prevBusyRef.current = isOrchestratorBusy;
    if (
      shouldAutoDrainQueuedMessages({
        isBusy: isOrchestratorTurnBusy,
        isSending,
        queueHeld,
        queuedCount: queuedMessages.length,
      })
    ) {
      const [nextItem, ...rest] = queuedMessages;
      storeSetQueuedMessages(sessionKey, rest);
      void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
    }
  }, [sessionKey, isOrchestratorBusy, isOrchestratorTurnBusy, isSending, queuedMessages, queueHeld, handleSendChat]);

  const handleInterrupt = async (force = false) => {
    if (!force && stoppingRef.current) return;
    stoppingRef.current = true;
    storeSetQueueHeld(sessionKey, true);
    try {
      const interruptedNodes = await hostApi.interruptOrchestrator(workspaceId, flowId, force);
      clearAllLiveTurns(sessionKey);
      toast.info(
        interruptedNodes.length > 0
          ? `${force ? "已强制终止" : "已停止"}编排及子节点：${interruptedNodes.join(", ")}`
          : force ? "已强制终止当前编排会话" : "已停止当前编排会话"
      );
      await loadAll();
    } catch (e) {
      toast.err(String(e));
    } finally {
      stoppingRef.current = false;
    }
  };

  sendChatRef.current = handleSendChat;

  const handleMessageLinkCopied = useCallback(() => {
    toast.ok("已复制消息链接");
  }, []);

  const handleQueueMessage = (payload: { text: string; attachments: ChatAttachment[] }) => {
    // 用户主动追加新消息时清除暂停抑制标记，确保本轮结束后可正常发送
    storeSetQueueHeld(sessionKey, false);
    storeSetQueuedMessages(sessionKey, (prev) => [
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
    storeSetQueueHeld(sessionKey, false);
    if (!isOrchestratorTurnBusy) {
      await handleSendChat(payload);
      return;
    }
    const cleanText = payload.text.trim();
    const uploads = toAttachmentUploads(payload.attachments);
    try {
      const delivered = await hostApi.sendOrchestratorFollowup(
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
      if (!detailRef.current?.orchestrator_busy && !getFlowSessionSnapshot(sessionKey).sending) {
        await handleSendChat(payload);
        return;
      }
      handleQueueMessage(payload);
      toast.info("当前会话暂不可实时插入，已放入待发送队列将在本轮结束后自动发送");
    } catch (e) {
      if (!detailRef.current?.orchestrator_busy && !getFlowSessionSnapshot(sessionKey).sending) {
        await handleSendChat(payload);
        return;
      }
      handleQueueMessage(payload);
      toast.warn(`实时插入失败（已入队）：${String(e)}`);
    }
  };

  const handlePromoteQueuedToSteer = (item: QueuedFollowupItem) => {
    if (!guardPromoteQueuedToSteer(item)) return;
    storeSetQueuedMessages(sessionKey, (prev) => prev.filter((q) => q.id !== item.id));
    void handleSteerMessage({ text: item.text, attachments: item.attachments });
  };

  const handleInterruptNode = useCallback(
    (nodeKey: string) => {
      void (async () => {
        try {
          await hostApi.interruptNode(workspaceId, flowId, nodeKey);
          await loadAll();
        } catch (e) {
          toast.err(String(e));
        }
      })();
    },
    [hostApi, workspaceId, flowId, loadAll]
  );

  const handleExpandDynamicNode = useCallback(
    async (nodeKey: string) => {
      try {
        await hostApi.expandDynamicNode(workspaceId, flowId, nodeKey);
        toast.ok("已触发动态节点展开");
        await loadAll();
      } catch (e) {
        toast.err(String(e));
      }
    },
    [hostApi, workspaceId, flowId, loadAll]
  );

  const handleUpdateNodeAgent = useCallback(
    async (nodeKey: string, agentId: string | null) => {
      try {
        const updated = await hostApi.updateNodeAgent(workspaceId, flowId, nodeKey, agentId);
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
    [hostApi, workspaceId, flowId, loadAll, detail?.package_agents, agents]
  );

  const handleUpdateNodeOverrides = useCallback(
    async (
      nodeKey: string,
      patch: Omit<NodeOverrideInput, "workspace_id" | "flow_id" | "node_key">
    ) => {
      try {
        const updated = await hostApi.updateNodeOverrides({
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
    [hostApi, workspaceId, flowId, loadAll]
  );

  const handleSubmitFlowApproval = useCallback(
    async (approvalId: string, verdict: ApprovalVerdict) => {
      try {
        await hostApi.submitApproval(workspaceId, approvalId, verdict);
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
    [hostApi, workspaceId, loadAll]
  );

  const handleApplyGraphPatch = useCallback(
    async (patch: GraphPatchTx) => {
      try {
        const res = await hostApi.applyGraphPatchTx(workspaceId, flowId, patch);
        toast.ok(`事务热改图已生效（${res.applied_ops} 项变更）`);
        await loadAll();
      } catch (e) {
        toast.err(`热改图被拦截：${String(e)}`);
        throw e;
      }
    },
    [hostApi, workspaceId, flowId, loadAll]
  );

  const handleRecoverFlow = useCallback(async () => {
    setRecovering(true);
    try {
      const plan = await hostApi.recoverFlow(workspaceId, flowId);
      await loadAll();
      toast.ok(
        `断点恢复完成：${plan.interrupted_nodes.length} 个中断节点已就绪，${plan.pending_approvals.length} 个待审批`
      );
    } catch (e) {
      toast.err(`断点恢复失败：${String(e)}`);
    } finally {
      setRecovering(false);
    }
  }, [hostApi, workspaceId, flowId, loadAll]);

  const handleExecuteSlash = (cmd: SlashCommandDef, args: string): Promise<boolean> =>
    executeSlashWithPriority(cmd, args);

  const handleClearSession = async () => {
    if (!detail) return;
    try {
      await hostApi.clearOrchestratorSession(workspaceId, flowId);
      storeClearQueuedMessages(sessionKey);
      await v3Actions.refreshRuntimeV3State(true);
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

  // 同步交付件与原生变更计数角标（不支持原生 Diff 且无历史记录时纯函数过滤残留 diff 标签）
  useEffect(() => {
    const count = groupedArtifacts.length;
    const diffCount = v3Actions.latestTurnDiffFileCount;
    setBrowserTabs((prev) => {
      let changed = false;
      const next: ContentBrowserTab[] = [];
      for (const tab of prev) {
        if (tab.id === "core:diff" && !v3Actions.canShowTurnDiff) {
          changed = true;
          continue;
        }
        if (tab.id === "core:artifacts" && tab.count !== count) {
          changed = true;
          next.push({ ...tab, count });
        } else if (tab.id === "core:diff" && tab.count !== diffCount) {
          changed = true;
          next.push({ ...tab, count: diffCount });
        } else {
          next.push(tab);
        }
      }
      return changed ? next : prev;
    });
  }, [groupedArtifacts.length, v3Actions.canShowTurnDiff, v3Actions.latestTurnDiffFileCount]);

  // 独立效应修正失效的 activeBrowserTabId（避免在 state updater 内嵌套 setState，空表安全回退 ""）
  useEffect(() => {
    if (!activeBrowserTabId) return;
    if (!browserTabs.some((tab) => tab.id === activeBrowserTabId)) {
      setActiveBrowserTabId(browserTabs[0]?.id ?? "");
    }
  }, [browserTabs, activeBrowserTabId]);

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

  const displayedOrchMessages = useMemo(
    () =>
      mergeOptimisticHumanMessage(
        orchMessages,
        optimisticHumanEntry?.item ?? null,
        optimisticHumanEntry?.anchorId ?? 0
      ),
    [orchMessages, optimisticHumanEntry]
  );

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
        const outcome = await hostApi.forkFlowFromNode(workspaceId, {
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
        onFlowForked?.(outcome.flow, hostId);
      } catch (e) {
        toast.err(`时间分叉失败：${String(e)}`);
        throw e;
      }
    },
    [hostApi, hostId, flowId, onFlowForked, workspaceId]
  );

  const effectiveRootPath = useMemo(() => {
    const wtPath = detail?.flow.worktree_path;
    const wtState = detail?.flow.worktree_state;
    if (wtPath && wtState !== "removed" && wtState !== "missing") {
      return wtPath;
    }
    return activeWorkspace?.root_path ?? "";
  }, [detail?.flow.worktree_path, detail?.flow.worktree_state, activeWorkspace?.root_path]);

  if (!detail) {
    return (
      <FlowDetailLoadingSheet
        leadingSlot={leadingSlot}
        hostId={hostId}
        hostPhase={hostPhase}
        workspaceName={activeWorkspace?.name}
        loadError={loadError}
        onRetry={() => void loadAll()}
        onOpenRemoteSettings={onOpenRemoteSettings}
      />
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
            hostId={hostId}
            workspaceId={workspaceId}
            flowId={flowId}
            runtimeConfigs={runtimeConfigs}
            readOnly
          />

          <InlineApprovalDock hostId={hostId} workspaceId={workspaceId} approvals={detail.approvals} onResolved={loadAll} onOpenApprovalCenter={onOpenApprovals} onInspectSubagent={subagents.setInspectedSubagentId} />
        </>
      ) : (
        <>
          <MessagesTimeline items={displayedOrchMessages} liveTurn={liveTurn} hostId={hostId} workspaceId={workspaceId} flowId={flowId} runtimeConfigs={runtimeConfigs} nativeSubagentRuns={sessionSnap.nativeSubagentRuns} onInspectSubagent={subagents.setInspectedSubagentId} onStopSubagent={subagents.stopSubagent} onEditHumanTurn={v3Actions.availability.canEditHumanTurn ? v3Actions.requestEditHumanTurn : undefined} onForkTurn={v3Actions.availability.canFork ? v3Actions.handleForkTurn : undefined} onUndoAssistantTurn={v3Actions.availability.canRewind ? v3Actions.requestUndoAssistantTurn : undefined} checkpointByTranscriptId={v3Actions.checkpointGateMap} hasNativeSession={sessionSnap.hasNativeSession} onMessageLinkCopied={handleMessageLinkCopied} />

          <InlineApprovalDock hostId={hostId} workspaceId={workspaceId} approvals={detail.approvals} onResolved={loadAll} onOpenApprovalCenter={onOpenApprovals} onInspectSubagent={subagents.setInspectedSubagentId} />

          <ChatComposer
            hostId={hostId} workspaceId={workspaceId} flowId={flowId}
            runtimeConfigs={runtimeConfigs}
            selectedRuntimeId={runtimeChoice}
            selectedModelId={modelChoice}
            selectedEffort={effortChoice}
            providerCommands={mergedProviderCommands}
            providerCommandsLoading={providerCommandsLoading}
            onRefreshProviderCommands={() => {
              if (runtimeChoice) void loadRuntimeCommands(runtimeChoice, true);
            }}
            pluginCommands={pluginCommands}
            sharedSkills={sharedSkills}
            flowScope="workflow"
            modelOptionPreferences={modelOptionPreferences}
            onCommitRuntimeOptions={handleCommitRuntimeOptions}
            onSelectModel={selectModel}
            onSelectEffort={selectEffort}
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
            queuedMessages={queuedMessages} queueHeld={queueHeld}
            onInterrupt={(force) => handleInterrupt(force)}
            onQueueMessage={handleQueueMessage}
            onSteerMessage={handleSteerMessage}
            onRemoveQueued={v3Actions.handleRemoveQueued}
            onPromoteQueuedToSteer={handlePromoteQueuedToSteer}
            onResumeQueue={v3Actions.handleResumeQueue} onClearQueue={v3Actions.handleClearQueue}
            onReorderQueued={v3Actions.handleReorderQueued} onUpdateQueued={v3Actions.handleUpdateQueued}
            onEnqueueNativeFollowup={isTurnBusyForHook ? v3Actions.handleEnqueueNativeFollowup : undefined} onConfigureQueue={v3Actions.handleConfigureQueue}
            configuringQueue={v3Actions.configuringQueue} nativeQueuedCount={v3Actions.nativeQueuedCount}
            canShowTurnDiff={v3Actions.canShowTurnDiff} turnDiffOpen={browserOpen && activeBrowserTabId === "core:diff"}
            turnDiffCount={v3Actions.latestTurnDiffFileCount} onOpenTurnDiff={() => openCoreBrowserTab("diff")}
            draftKey={`flow:${sessionKey}`}
            showHandoffPicker={willSwitchRuntime}
            handoffMode={handoffMode}
            onSelectHandoffMode={setHandoffMode}
            contextUsage={sessionSnap.contextUsage} compactionStatus={sessionSnap.compactionStatus}
            autoCompactionEnabled={sessionSnap.autoCompactionEnabled} compacting={v3Actions.compacting}
            togglingAutoCompaction={v3Actions.togglingAutoCompaction} onCompactSession={v3Actions.handleCompactSession}
            onToggleAutoCompaction={v3Actions.handleToggleAutoCompaction} stagedRewind={sessionSnap.stagedRewind}
            stagedRewindBusy={v3Actions.stagedRewindBusy} onUnrevertStagedRewind={v3Actions.handleUnrevertStagedRewind}
            onCommitStagedRewind={v3Actions.handleCommitStagedRewind} canAskSideQuestion={v3Actions.availability.canAskSideQuestion}
            sideQuestionOpen={v3Actions.sideQuestionOpen} onToggleSideQuestion={v3Actions.toggleSideQuestion}
            composerAnchorRef={composerAnchorRef}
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
      await hostApi.updateFlowResilience(workspaceId, flowId, editAutonomy, {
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
      const res = await hostApi.exportFlowAsPlaybook(workspaceId, flowId, {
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

        const traceShowTopologyBtn = Boolean(
          traceNodeRec &&
            (traceNodeRec.kind === "workflow" || traceNodeRec.is_dynamic) &&
            (traceHasChildren || traceNodeRec.is_dynamic)
        );
        const hasTraceActions = Boolean(
          traceParentWorkflow ||
            traceNodeRec?.kind === "workflow" ||
            traceShowTopologyBtn ||
            (canStopTraceNode && traceNodeKey)
        );
        const traceShowNodeKey = Boolean(
          traceNodeKey && traceNodeRec?.title && traceNodeRec.title !== traceNodeKey
        );
        const traceMetaItems: ReactNode[] = [];
        if (traceShowNodeKey && traceNodeKey) {
          traceMetaItems.push(
            <span
              key="node-key"
              className="zf-trace-meta-code"
              title={`节点 ID：${traceNodeKey}`}
            >
              {traceNodeKey}
            </span>
          );
        }
        if (traceLatestSession) {
          traceMetaItems.push(
            <span
              key="run-id"
              className="zf-trace-meta-code zf-tabular"
              title={`运行 ID：${traceLatestSession.run_id}`}
            >
              {traceLatestSession.run_id}
            </span>
          );
        }
        traceMetaItems.push(
          <span key="readonly" className="zf-trace-meta-text">
            只读
          </span>
        );

        return (
          <div className="zf-trace-pane">
            <div className="zf-trace-toolbar">
              <div className="zf-trace-identity">
                <div className="zf-trace-title-row">
                  {traceNodeRec?.kind === "workflow" && (
                    <Badge variant="info" className="zf-trace-kind-badge">
                      <Bot size={11} strokeWidth={1.5} /> 编排
                    </Badge>
                  )}
                  <strong
                    className="zf-trace-title zf-truncate"
                    title={traceNodeRec?.title || traceNodeKey || ""}
                  >
                    {traceNodeRec?.title || traceNodeKey || "未选择节点"}
                  </strong>
                </div>

                <div className="zf-trace-meta-line">
                  {traceMetaItems.map((item, idx) => (
                    <span key={idx} className="zf-trace-meta-item">
                      {idx > 0 && (
                        <span className="zf-trace-meta-sep" aria-hidden="true">
                          ·
                        </span>
                      )}
                      {item}
                    </span>
                  ))}
                </div>
              </div>

              {(traceNodeRec || hasTraceActions) && (
                <div className="zf-trace-actions">
                  {traceNodeRec && (
                    <StatusBadge
                      status={traceDisplayStatus ?? traceNodeRec.status}
                    />
                  )}
                  {traceNodeRec && hasTraceActions && (
                    <span className="zf-trace-actions-sep" aria-hidden="true" />
                  )}
                  {traceParentWorkflow && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title={`打开所属工作流「${traceParentWorkflow.title}」的编排 Agent 轨迹`}
                      onClick={() => openNodeTraceTab(traceParentWorkflow.node_key)}
                    >
                      <Bot size={12} strokeWidth={1.5} /> 所属编排
                    </Button>
                  )}
                  {traceNodeRec?.kind === "workflow" && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title="在主对话栏展开查看该工作流编排 Agent 会话轨迹"
                      onClick={() => setCenterOrchKey(traceNodeRec.node_key)}
                    >
                      <Maximize2 size={12} strokeWidth={1.5} /> 主栏查看
                    </Button>
                  )}
                  {traceShowTopologyBtn && traceNodeRec && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title="在运行画布中定位该节点内部拓扑"
                      onClick={() => {
                        setTopoScopeKey(traceNodeRec.node_key);
                        openCoreBrowserTab("canvas");
                      }}
                    >
                      <FolderTree size={12} strokeWidth={1.5} /> 定位拓扑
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
              )}
            </div>

            <MessagesTimeline
              items={traceMessages}
              liveTurn={traceLiveTurn}
              emptyTitle={
                traceNodeRec?.kind === "workflow"
                  ? "该工作流节点的编排 Agent 暂无轨迹"
                  : "暂无轨迹"
              }
              hostId={hostId}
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
              hostId={hostId}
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

      case "diff":
        return (
          <TurnDiffSheet
            variant="tab"
            turnDiffs={sessionSnap.turnDiffs}
            loading={v3Actions.turnDiffsLoading}
            onRefresh={() => v3Actions.refreshTurnDiffs(false)}
          />
        );

      case "files":
        return (
          <WorkspaceFileTreePane
            key={`${hostId}::${effectiveRootPath || "empty"}`}
            hostId={hostId}
            rootPath={effectiveRootPath}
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
            key={`${hostId}::${tabItem.filePath ?? ""}::${effectiveRootPath}`}
            hostId={hostId}
            filePath={tabItem.filePath ?? ""}
            relPath={tabItem.relPath ?? tabItem.title}
            workspaceName={activeWorkspace?.name ?? "workspace"}
          />
        );

      case "terminal":
        return (
          <WorkspaceTerminalPane
            key={`${tabItem.sessionId ?? `term:${hostId}:${flowId}:1`}::${effectiveRootPath}`}
            hostId={hostId}
            sessionId={tabItem.sessionId ?? `term:${hostId}:${flowId}:1`}
            initialCwd={effectiveRootPath}
            isActive={isVisible && browserOpen && tabActive}
            onNewTerminal={handleAddTerminalTab}
          />
        );

      case "plugin": {
        const matchedSlot = pluginDrawerSlots.find(
          (s) =>
            s.plugin_name === tabItem.pluginName && s.slot_id === tabItem.pluginSlotId
        );
        if (!matchedSlot) {
          return (
            <div className="zf-browser-empty-wrap">
              <EmptyState
                icon={<Puzzle size={16} strokeWidth={1.5} />}
                title="该插件扩展面板已不可用"
                description="对应插件可能已被卸载或停用，可关闭此标签页。"
              />
            </div>
          );
        }
        return (
          <PluginSlotHost
            hostId={hostId}
            slot={matchedSlot}
            context={{
              workspaceId,
              flowId,
              nodeKey: selectedNode,
            }}
          />
        );
      }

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
            hostId={hostId}
            rootPath={effectiveRootPath}
            artifactCount={groupedArtifacts.length}
            turnDiffCount={v3Actions.latestTurnDiffFileCount}
            coreTabKinds={
              v3Actions.canShowTurnDiff
                ? ["canvas", "artifacts", "diff", "files", "terminal"]
                : ["canvas", "artifacts", "files", "terminal"]
            }
            traceNodes={traceNodes}
            pluginDrawerSlots={pluginDrawerSlots}
            onOpenCoreTab={(kind) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "core", kind })
            }
            onOpenTraceNode={(nodeKey) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "trace", nodeKey })
            }
            onOpenFile={(filePath, relPath) =>
              replaceNewTabOrOpen(tabItem.id, { mode: "file", filePath, relPath })
            }
            onOpenPluginSlot={(slot) =>
              replaceNewTabOrOpen(tabItem.id, {
                mode: "plugin",
                pluginName: slot.plugin_name,
                slotId: slot.slot_id,
                title: slot.title,
              })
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
      {/* 左栏：编排对话独立圆角 Sheet */}
      {showChatPane && (
        <Sheet className="zf-flow-chat-pane" ariaLabel="编排对话">
          <SheetHeader
            leadingSlot={leadingSlot}
            reserveWindowControls={!browserOpen}
            className="zf-flow-chat-sheet-header"
          >
            <div className="zf-flow-chat-header-inner" data-tauri-drag-region>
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
                    title={`${detail.flow.workflow_name} (${detail.flow.flow_id}) · ${getOrchestrationModeLabel(extractWorkflowOrchestrationMode(detail.flow.workflow_yaml))}`}
                  >
                    {detail.flow.workflow_name}
                  </strong>
                  <WorktreeSessionBadge
                    workspaceId={workspaceId}
                    flow={detail.flow}
                    onWorktreeChanged={() => {
                      void loadAll();
                      onWorktreeChanged?.();
                    }}
                  />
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
                {!browserOpen && <PortsForwardPopover hostId={hostId} />}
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
                    <PanelRightOpen size={14} strokeWidth={1.5} />
                  </Button>
                )}
              </div>
            </div>
          </SheetHeader>
          <HostConnectionBanner hostId={hostId} onOpenRemoteSettings={onOpenRemoteSettings} />
          <div ref={subagents.setDrawerPortalEl} className="zf-flow-chat-body">
            <WorktreeSessionBanner
              workspaceId={workspaceId}
              flow={detail.flow}
              onFlowUpdated={(updated) => {
                setDetail((prev) => (prev ? { ...prev, flow: updated } : prev));
                onWorktreeChanged?.();
                void loadAll();
              }}
            />
            {renderChatPaneBody()}
            {subagents.inspectedSubagentId && detail && (
              <SubagentDetailDrawer
                hostId={hostId}
                workspaceId={workspaceId}
                flowId={flowId}
                sessionKey={sessionKey}
                subagentId={subagents.inspectedSubagentId}
                portalContainer={subagents.drawerPortalEl}
                runs={Object.values(sessionSnap.nativeSubagentRuns)}
                approvals={detail.approvals}
                runtimeConfigs={runtimeConfigs}
                permissionScopeMode="workflow"
                onSelectSubagent={subagents.setInspectedSubagentId}
                onStopSubagent={subagents.stopSubagent}
                onApprovalResolved={loadAll}
                onClose={() => subagents.setInspectedSubagentId(null)}
              />
            )}
          </div>
        </Sheet>
      )}

      {/* 双圆角 Sheet 之间的 8px 柔和拖拽缝隙 */}
      {browserOpen && !browserMaximized && (
        <SheetSplitResizer
          active={isResizingRight}
          ariaLabel="调整对话区与内容浏览器宽度"
          ariaValueNow={effectiveRightPaneWidth}
          ariaValueMin={MIN_RIGHT_PANE_WIDTH}
          onPointerDown={handleStartRightResize}
          onDoubleClick={() => setRightPaneWidth(DEFAULT_RIGHT_PANE_WIDTH)}
          onKeyDown={handleRightResizerKeyDown}
        />
      )}

      {/* 右栏：内容浏览器独立圆角 Sheet */}
      {browserOpen && (
        <Sheet
          className="zf-flow-browser-wrap"
          ariaLabel="内容浏览器"
          style={
            browserMaximized
              ? { flex: "1 1 0", width: "100%" }
              : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
          }
        >
          <SheetHeader
            leadingSlot={browserMaximized ? leadingSlot : undefined}
            reserveWindowControls
            className="zf-flow-browser-sheet-header"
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
              actionsSlot={<PortsForwardPopover hostId={hostId} />}
            />
          </SheetHeader>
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
        </Sheet>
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
            hostId={hostId}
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
        hostId={hostId}
        mode={agentDrawer.mode}
        sourceAgent={agentDrawer.agent}
        runtimeConfigs={runtimeConfigs}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setAgentDrawer((prev) => ({ ...prev, open: false }))}
        onSaved={(_saved, nextAgents) => {
          if (hostId === LOCAL_HOST_ID) {
            onAgentsUpdated?.(nextAgents);
          }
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

      <RewindConfirmModal open={v3Actions.rewindModalOpen} rewindMode={v3Actions.availability.rewindMode} submitting={v3Actions.rewinding} onConfirm={v3Actions.confirmRewind} onClose={v3Actions.closeRewindModal} />
      <SideQuestionPopover open={v3Actions.sideQuestionOpen} sideQuestionMode={v3Actions.availability.sideQuestionMode} flowId={flowId} initialPrompt={v3Actions.sideQuestionInitial} anchorRef={composerAnchorRef} onAsk={v3Actions.submitSideQuestion} onClose={v3Actions.closeSideQuestion} />

      {/* 插件斜杠命令多行输出展示 Modal */}
      <Modal
        open={Boolean(pluginCmdResult)}
        onClose={() => setPluginCmdResult(null)}
        title={`插件命令结果 · ${pluginCmdResult?.command ?? ""}`}
        subtitle={pluginCmdResult ? `来源插件：${pluginCmdResult.plugin_name}` : undefined}
        size="md"
        footer={
          <>
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                if (!pluginCmdResult) return;
                void navigator.clipboard
                  .writeText(pluginCmdResult.output)
                  .then(() => toast.ok("已复制命令输出"))
                  .catch(() => toast.err("复制到剪贴板失败"));
              }}
            >
              <Copy size={13} strokeWidth={1.5} />
              复制输出
            </Button>
            <Button variant="primary" size="sm" onClick={() => setPluginCmdResult(null)}>
              关闭
            </Button>
          </>
        }
      >
        <pre
          className="zf-mono"
          style={{
            margin: 0,
            padding: 12,
            borderRadius: "var(--zf-radius-md)",
            background: "var(--zf-bg-surface)",
            border: "1px solid var(--zf-border-subtle)",
            color: "var(--zf-text-primary)",
            fontSize: "var(--zf-text-xs)",
            lineHeight: 1.55,
            whiteSpace: "pre-wrap",
            wordBreak: "break-word",
            maxHeight: "60vh",
            overflowY: "auto",
            overscrollBehavior: "contain",
          }}
        >
          {pluginCmdResult?.output ?? ""}
        </pre>
      </Modal>
    </div>
  );
}

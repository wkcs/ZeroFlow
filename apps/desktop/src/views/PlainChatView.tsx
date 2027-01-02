import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Copy, MessageSquare, PanelRightOpen, Puzzle } from "lucide-react";
import { api } from "../api";
import { subscribeHostEvent, useHostStore } from "../stores/hostStore";
import { HostConnectionBanner } from "../components/remote/HostConnectionBanner";
import { PortsForwardPopover } from "../components/remote/PortsForwardPopover";
import { BrowserNewTabPane } from "../components/browser/BrowserNewTabPane";
import {
  ContentBrowserPane,
  ContentBrowserTabBar,
} from "../components/browser/ContentBrowserPane";
import { useContentBrowserTabs, useSplitPaneWidth } from "../components/browser/useContentBrowserTabs";
import { WorkspaceFileTreePane } from "../components/browser/WorkspaceFileTreePane";
import { WorkspaceFileViewerPane } from "../components/browser/WorkspaceFileViewerPane";
import { WorkspaceTerminalPane } from "../components/browser/WorkspaceTerminalPane";
import { PluginSlotHost } from "../components/plugins";
import {
  WorktreeSessionBadge,
  WorktreeSessionBanner,
} from "../components/worktree/WorktreeSessionBadge";
import { ChatComposer } from "../components/chat/ChatComposer";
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
import {
  clearOptimisticHuman,
  clearOrchestratorLiveTurn,
  getFlowSessionSnapshot,
  makeFlowSessionKey,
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
import { isSkillReloadCommand } from "../components/chat/composerSlashSearch";
import { useFlowModelAndSlash } from "../components/chat/useFlowModelAndSlash";
import {
  Badge,
  Button,
  EmptyState,
  HorizontalScrollStrip,
  Modal,
  ModelBrandIcon,
  RuntimeBrandIcon,
  Sheet,
  SheetHeader,
  SheetSplitResizer,
  StatusBadge,
  toast,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  type ChatAttachmentUpload,
  type ExecutePluginCommandResult,
  type FlowDetail,
  type FlowRecord,
  type HandoffStrategy,
  type HostId,
  type IndexedCommand,
  type IndexedUiSlot,
  type RuntimeView,
  type SlashCommandDescriptor,
  type TranscriptItemRecord,
  type WorkspaceRecord,
} from "../types";
import type { ContentBrowserTab } from "../components/browser/browserTypes";
import { getSessionDisplayTitle } from "../utils/sessionTitle";
import {
  isSameBrandAsRuntime,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";

interface Props {
  leadingSlot?: ReactNode;
  /** 所属主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)` 并按复合键隔离会话实时态） */
  hostId?: HostId;
  workspaceId: string;
  flowId: string;
  flow: FlowRecord;
  runtimeConfigs: RuntimeView[];
  activeWorkspace: WorkspaceRecord | null;
  isVisible?: boolean;
  onOpenSettings?: () => void;
  onOpenRemoteSettings?: () => void;
  onOpenApprovals?: () => void;
  /** 会话绑定的 Worktree 状态或目录发生变更时通知外层刷新侧栏与列表 */
  onWorktreeChanged?: () => void;
  /** 从某轮回复创建原生对话分支后通知外层更新列表并切换至新分支 */
  onFlowForked?: (flow: FlowRecord, hostId: HostId) => void;
}

const RIGHT_PANE_WIDTH_STORAGE_KEY = "zeroflow.plainChat.browserWidth.v1";
const DEFAULT_RIGHT_PANE_WIDTH = 480;
const MIN_CENTER_PANE_WIDTH = 360;
const MIN_RIGHT_PANE_WIDTH = 320;

/** 普通对话默认打开的内容浏览器标签：仅工作区文件（画布、交付件等工作流特有面板不开放） */
function createPlainChatBrowserTabs(): ContentBrowserTab[] {
  return [{ id: "core:files", kind: "files", title: "文件" }];
}

/**
 * 非工作流模式「普通对话」页：不编排工作流，透传运行时的常规开发能力，
 * 同时接入 ZeroFlow 统一提问/权限审批（禁用原生提问，内置 `zeroflow-ui` MCP 与 `zf-chat` 规范）；
 * 右侧内容浏览器仅开放工作区文件与终端（不含画布、交付件、节点轨迹等工作流特有面板）。
 */
export function PlainChatView({
  leadingSlot,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  flow,
  runtimeConfigs,
  activeWorkspace,
  isVisible = true,
  onOpenSettings,
  onOpenRemoteSettings,
  onOpenApprovals,
  onWorktreeChanged,
  onFlowForked,
}: Props) {
  const sessionKey = useMemo(() => makeFlowSessionKey(hostId, flowId), [hostId, flowId]);
  const hostApi = useMemo(() => api.forHost(hostId), [hostId]);
  const { statuses: hostStatuses } = useHostStore();
  const hostPhase =
    hostId === LOCAL_HOST_ID ? "connected" : hostStatuses[hostId]?.phase ?? "disconnected";
  const prevHostPhaseRef = useRef(hostPhase);
  // 从全局会话存储按复合键订阅本会话的实时流式态、乐观消息、排队消息与已缓存记录
  const sessionSnap = useFlowSession(sessionKey);
  const liveTurn = sessionSnap.orchestratorLiveTurn;
  const optimisticHumanEntry = sessionSnap.optimisticHuman;
  const isSending = sessionSnap.sending;
  const queuedMessages = sessionSnap.queuedMessages;
  const queueHeld = sessionSnap.queueHeld;

  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [messages, setMessages] = useState<TranscriptItemRecord[]>(
    () => getFlowSessionSnapshot(sessionKey).cachedMessages
  );
  const {
    inspectedSubagentId,
    setInspectedSubagentId,
    drawerPortalEl,
    setDrawerPortalEl,
    refreshSubagents,
    stopSubagent,
  } = useFlowSubagents({ hostId, flowId, sessionKey, hostPhase });
  // 右侧内容浏览器（仅工作区文件 / 终端），宽度与标签状态均按主机 + 会话独立
  const browser = useContentBrowserTabs({
    hostId,
    namespace: flowId,
    initialTabs: createPlainChatBrowserTabs(),
    initialActiveId: "core:files",
  });
  const {
    splitContainerRef,
    effectiveRightPaneWidth,
    isResizing,
    startResize,
    handleResizerKeyDown,
    resetWidth,
  } = useSplitPaneWidth({
      storageKey: RIGHT_PANE_WIDTH_STORAGE_KEY,
      defaultWidth: DEFAULT_RIGHT_PANE_WIDTH,
      minWidth: MIN_RIGHT_PANE_WIDTH,
      minCenterWidth: MIN_CENTER_PANE_WIDTH,
    });
  const [restoredDraft, setRestoredDraft] = useState<{
    id: number;
    text: string;
    attachments: ChatAttachment[];
  } | null>(null);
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
    inputsJson: flow.inputs_json,
    preferCodexOrClaude: false,
  });
  const [handoffMode, setHandoffMode] = useState<HandoffStrategy>("auto");
  const lastActiveRuntimeId = useMemo(
    () => deriveLastActiveRuntimeId(messages),
    [messages]
  );
  const willSwitchRuntime = Boolean(
    lastActiveRuntimeId && runtimeChoice && lastActiveRuntimeId !== runtimeChoice
  );
  useEffect(() => {
    setHandoffMode("auto");
  }, [sessionKey, willSwitchRuntime]);
  const [providerCommands, setProviderCommands] = useState<SlashCommandDescriptor[]>([]);
  const [providerCommandsLoading, setProviderCommandsLoading] = useState(false);
  const [pluginCommands, setPluginCommands] = useState<IndexedCommand[]>([]);
  const [pluginDrawerSlots, setPluginDrawerSlots] = useState<IndexedUiSlot[]>([]);
  const pluginExtReqSeqRef = useRef(0);
  const [pluginCmdResult, setPluginCmdResult] = useState<ExecutePluginCommandResult | null>(null);
  const isTurnBusyForHook = Boolean(liveTurn) || Boolean(detail?.orchestrator_busy) || isSending;
  const composerAnchorRef = useRef<HTMLDivElement | null>(null);
  const loadAllRef = useRef<() => Promise<void>>(async () => {});
  const sendChatRef = useRef<
    (payload: { text: string; attachments: ChatAttachment[] }) => Promise<void>
  >(async () => {});
  const v3Actions = useFlowRuntimeV3Actions({
    hostId,
    hostApi,
    hostPhase,
    workspaceId,
    flowId,
    sessionKey,
    runtimeConfigs,
    runtimeChoice,
    sessionSnap,
    isBusy: isTurnBusyForHook,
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
    flowScope: "plain",
    probedCommands: providerCommands,
    pluginCommands,
    isBusy: isTurnBusyForHook,
    capabilities: v3Actions.activeCapabilities,
    hasNativeSession: sessionSnap.hasNativeSession,
    hasTurnDiffs: sessionSnap.turnDiffs.length > 0,
    onPluginCommandResult: setPluginCmdResult,
    onCompactSession: v3Actions.handleCompactSession,
    onOpenSideQuestion: v3Actions.openSideQuestion,
    onOpenTurnDiff: v3Actions.openTurnDiffDrawer,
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

  const mountedRef = useRef(true);
  const activeSessionKeyRef = useRef(sessionKey);
  const loadSeqRef = useRef(0);
  const detailRef = useRef<FlowDetail | null>(null);
  const stoppingRef = useRef(false);

  useEffect(() => {
    activeSessionKeyRef.current = sessionKey;
  }, [sessionKey]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const loadAll = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    const reqKey = sessionKey;
    const [detailRes, orchRes] = await Promise.allSettled([
      hostApi.getFlowDetail(workspaceId, flowId),
      hostApi.listTranscripts(flowId, "orchestrator"),
      refreshSubagents(),
      v3Actions.refreshRuntimeV3State(false),
    ]);
    if (seq !== loadSeqRef.current || activeSessionKeyRef.current !== reqKey) return;
    if (orchRes.status === "fulfilled") {
      const orch = orchRes.value;
      setMessages(orch);
      setCachedMessages(reqKey, orch);
    }
    if (detailRes.status === "fulfilled") {
      const d = detailRes.value;
      detailRef.current = d;
      setDetail(d);
      setFlowRuntimeOptionsState(reqKey, {
        permissionMode: d.flow.permission_mode ?? null,
        interactionMode: d.flow.interaction_mode === "plan" ? "plan" : "default",
        extraOptions: d.flow.extra_options ?? {},
      });
      setFlowBusy(reqKey, Boolean(d.orchestrator_busy));
      if (!d.orchestrator_busy && !getFlowSessionSnapshot(reqKey).sending) {
        clearOrchestratorLiveTurn(reqKey);
      }
    }
  }, [hostApi, sessionKey, workspaceId, flowId, refreshSubagents, v3Actions.refreshRuntimeV3State]);
  loadAllRef.current = loadAll;

  useEffect(() => {
    if (hostPhase === "connected") {
      void loadAll();
    }
  }, [hostPhase, loadAll]);

  useEffect(() => {
    const unlistenFlow = subscribeHostEvent<string>("zeroflow://flow-updated", (envelope) => {
      if (envelope.host_id !== hostId) return;
      const fid = envelope.payload;
      if (fid === flowId || fid === "*") {
        void loadAll();
      }
    });
    const unlistenApproval = subscribeHostEvent<string>(
      "zeroflow://approval-updated",
      (envelope) => {
        if (envelope.host_id !== hostId) return;
        const fid = envelope.payload;
        if (fid === flowId || fid === "*") {
          void loadAll();
        }
      }
    );

    const unlistenWorktree = subscribeHostEvent("zeroflow://worktree-updated", (envelope) => {
      if (envelope.host_id !== hostId) return;
      void loadAll();
    });

    return () => {
      unlistenFlow();
      unlistenApproval();
      unlistenWorktree();
    };
  }, [hostId, flowId, loadAll]);

  // 远端主机重连恢复后自动对账最新会话记录
  useEffect(() => {
    const prev = prevHostPhaseRef.current;
    prevHostPhaseRef.current = hostPhase;
    if (hostId !== LOCAL_HOST_ID && prev !== "connected" && hostPhase === "connected") {
      void loadAll();
    }
  }, [hostId, hostPhase, loadAll]);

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

  // 流式状态与后端繁忙快照的自愈对账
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
  }, [liveTurn, detail, isSending, loadAll]);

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
      const anchorId = latestTranscriptId(messages);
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
          flowId,
          cleanMessage,
          runtimeChoice || undefined,
          modelChoice || undefined,
          effortChoice || undefined,
          uploads,
          sendHandoffMode
        );
        setFlowSending(sendSessionKey, false);
        if (mountedRef.current && activeSessionKeyRef.current === sendSessionKey) {
          await loadAll();
          if (isSkillReloadCommand(cleanMessage) && runtimeChoice) {
            void loadRuntimeCommands(runtimeChoice, true);
          }
        }
      } catch (e) {
        setFlowSending(sendSessionKey, false);
        toast.err(String(e));
        if (mountedRef.current && activeSessionKeyRef.current === sendSessionKey) {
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
        // 仅当组件仍挂载且后端已空闲时兜底清理，后台切走期间交由 turn_end 与切回 loadAll 对账
        if (
          mountedRef.current &&
          activeSessionKeyRef.current === sendSessionKey &&
          !detailRef.current?.orchestrator_busy
        ) {
          clearOrchestratorLiveTurn(sendSessionKey);
        }
      }
    },
    [hostApi, sessionKey, workspaceId, flowId, runtimeChoice, modelChoice, effortChoice, willSwitchRuntime, handoffMode, loadAll, loadRuntimeCommands, messages]
  );
  sendChatRef.current = handleSendChat;

  // 回合结束后自动发送排队消息（`queueHeld === true` 时严格暂停，等待用户显式恢复）
  const isBusy = Boolean(liveTurn) || Boolean(detail?.orchestrator_busy) || isSending;
  useEffect(() => {
    if (
      !shouldAutoDrainQueuedMessages({
        isBusy,
        isSending,
        queueHeld,
        queuedCount: queuedMessages.length,
      })
    ) {
      return;
    }
    const [nextItem, ...rest] = queuedMessages;
    storeSetQueuedMessages(sessionKey, rest);
    void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
  }, [sessionKey, isBusy, isSending, queuedMessages, queueHeld, handleSendChat]);

  const handleInterrupt = async (force = false) => {
    if (!force && stoppingRef.current) return;
    stoppingRef.current = true;
    storeSetQueueHeld(sessionKey, true);
    try {
      await hostApi.interruptOrchestrator(workspaceId, flowId, force);
      clearOrchestratorLiveTurn(sessionKey);
      toast.info(force ? "已强制终止当前回复" : "已停止当前回复");
      await loadAll();
    } catch (e) {
      toast.err(String(e));
    } finally {
      stoppingRef.current = false;
    }
  };

  const handleQueueMessage = (payload: { text: string; attachments: ChatAttachment[] }) => {
    storeSetQueueHeld(sessionKey, false);
    storeSetQueuedMessages(sessionKey, (prev) => [
      ...prev,
      {
        id: `q-${Date.now()}-${prev.length}`,
        text: payload.text,
        attachments: payload.attachments,
        createdAt: Date.now(),
      },
    ]);
  };

  const handleSteerMessage = async (payload: { text: string; attachments: ChatAttachment[] }) => {
    storeSetQueueHeld(sessionKey, false);
    if (!detailRef.current?.orchestrator_busy && !getFlowSessionSnapshot(sessionKey).sending) {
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

  // 执行优先级：plain 作用域 builtin → provider / mcp_prompt / skill（直透后端）→ pluginCommands
  const handleExecuteSlash = useCallback(
    (cmd: SlashCommandDef, args: string): Promise<boolean> =>
      executeSlashWithPriority(cmd, args),
    [executeSlashWithPriority]
  );

  const handleClearSession = async () => {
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

  const activeFlowRecord = detail?.flow ?? flow;
  const effectiveRootPath = useMemo(() => {
    const wtPath = activeFlowRecord.worktree_path;
    const wtState = activeFlowRecord.worktree_state;
    if (wtPath && wtState !== "removed" && wtState !== "missing") {
      return wtPath;
    }
    return activeWorkspace?.root_path ?? "";
  }, [activeFlowRecord.worktree_path, activeFlowRecord.worktree_state, activeWorkspace?.root_path]);

  const title = useMemo(() => getSessionDisplayTitle(activeFlowRecord), [activeFlowRecord]);
  const runtimeLabel = runtimeChoice
    ? resolveRuntimeDisplayName(runtimeConfigs, runtimeChoice)
    : "";
  const modelLabel = useMemo(() => {
    if (!modelChoice) return "";
    const rt = runtimeConfigs.find((r) => r.runtime_id === runtimeChoice);
    return rt?.scan?.models.find((m) => m.id === modelChoice)?.display_name ?? modelChoice;
  }, [modelChoice, runtimeChoice, runtimeConfigs]);

  // 真实落盘的用户消息一旦到达（ID 大于发送时锚点），即不再渲染本地乐观消息，避免同一消息重复显示
  const displayedMessages = useMemo(
    () =>
      mergeOptimisticHumanMessage(
        messages,
        optimisticHumanEntry?.item ?? null,
        optimisticHumanEntry?.anchorId ?? 0
      ),
    [messages, optimisticHumanEntry]
  );
  const nativeSubagentRunList = useMemo(
    () => Object.values(sessionSnap.nativeSubagentRuns),
    [sessionSnap.nativeSubagentRuns]
  );

  const showChatPane = !browser.browserOpen || !browser.browserMaximized;

  const renderBrowserTabContent = (tabItem: ContentBrowserTab, tabActive: boolean) => {
    switch (tabItem.kind) {
      case "files":
        return (
          <WorkspaceFileTreePane
            key={`${hostId}::${effectiveRootPath || "empty"}`}
            hostId={hostId}
            rootPath={effectiveRootPath}
            workspaceName={activeWorkspace?.name ?? "workspace"}
            activeFilePath={
              browser.browserTabs.find((t) => t.id === browser.activeBrowserTabId)?.filePath ?? null
            }
            onOpenFile={browser.openFileTab}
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
            isActive={isVisible && browser.browserOpen && tabActive}
            onNewTerminal={browser.addTerminalTab}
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
              nodeKey: null,
            }}
          />
        );
      }
      case "newtab":
        return (
          <BrowserNewTabPane
            hostId={hostId}
            rootPath={effectiveRootPath}
            artifactCount={0}
            coreTabKinds={["files", "terminal"]}
            pluginDrawerSlots={pluginDrawerSlots}
            onOpenCoreTab={(kind) => browser.replaceNewTabOrOpen(tabItem.id, { mode: "core", kind })}
            onOpenTraceNode={() => {}}
            onOpenFile={(filePath, relPath) =>
              browser.replaceNewTabOrOpen(tabItem.id, { mode: "file", filePath, relPath })
            }
            onOpenPluginSlot={(slot) =>
              browser.replaceNewTabOrOpen(tabItem.id, {
                mode: "plugin",
                pluginName: slot.plugin_name,
                slotId: slot.slot_id,
                title: slot.title,
              })
            }
          />
        );
      default:
        return null;
    }
  };

  return (
    <div
      ref={splitContainerRef}
      className={`zf-flow-shell zf-plain-chat-shell ${isResizing ? "is-resizing" : ""}`.trim()}
    >
      {/* 左栏：普通对话独立圆角 Sheet */}
      {showChatPane && (
        <Sheet className="zf-flow-chat-pane zf-plain-chat-pane" ariaLabel="普通对话">
          <SheetHeader
            leadingSlot={leadingSlot}
            reserveWindowControls={!browser.browserOpen}
            className="zf-flow-chat-sheet-header"
          >
            <div className="zf-flow-chat-header-inner" data-tauri-drag-region>
              <HorizontalScrollStrip
                className="zf-titlebar-flow-chat-strip"
                trackClassName="zf-titlebar-flow-chat-track"
                ariaLabel="普通对话顶栏状态栏"
              >
                <div className="zf-flow-chat-header-left" data-tauri-drag-region>
                  <MessageSquare
                    size={15}
                    strokeWidth={1.5}
                    style={{ flexShrink: 0, color: "var(--zf-text-secondary)" }}
                  />
                  <strong className="zf-truncate zf-flow-chat-title" title={title}>
                    {title}
                  </strong>
                  <Badge variant="neutral">普通对话</Badge>
                  <WorktreeSessionBadge
                    workspaceId={workspaceId}
                    flow={activeFlowRecord}
                    onWorktreeChanged={() => {
                      void loadAll();
                      onWorktreeChanged?.();
                    }}
                  />
                  {isBusy ? (
                    <StatusBadge status="running" />
                  ) : (
                    <span
                      className="zf-text-xs zf-text-muted zf-truncate"
                      style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}
                    >
                      {runtimeChoice && <RuntimeBrandIcon runtimeId={runtimeChoice} size={12} />}
                      <span>{runtimeLabel}</span>
                      {modelLabel && (
                        <>
                          <span>·</span>
                          {!isSameBrandAsRuntime(runtimeChoice, modelChoice, modelLabel) && (
                            <ModelBrandIcon modelId={modelChoice} modelName={modelLabel} size={12} />
                          )}
                          <span className="zf-truncate">{modelLabel}</span>
                        </>
                      )}
                    </span>
                  )}
                </div>
              </HorizontalScrollStrip>

              <div className="zf-flow-chat-header-right" data-tauri-drag-region>
                {activeWorkspace?.name ? (
                  <span
                    className="zf-text-xs zf-text-muted zf-truncate"
                    title={`工作目录：${effectiveRootPath || activeWorkspace.root_path}`}
                    data-tauri-drag-region
                  >
                    {activeWorkspace.name}
                  </span>
                ) : null}
                {!browser.browserOpen && <PortsForwardPopover hostId={hostId} />}
                {!browser.browserOpen && (
                  <Button
                    variant="ghost"
                    size="icon"
                    title="打开文件浏览器"
                    aria-label="打开文件浏览器"
                    onClick={() => browser.setBrowserOpen(true)}
                  >
                    <PanelRightOpen size={14} strokeWidth={1.5} />
                  </Button>
                )}
              </div>
            </div>
          </SheetHeader>
          <HostConnectionBanner hostId={hostId} onOpenRemoteSettings={onOpenRemoteSettings} />
          <div ref={setDrawerPortalEl} className="zf-flow-chat-body">
            <WorktreeSessionBanner
              workspaceId={workspaceId}
              flow={activeFlowRecord}
              onFlowUpdated={(updated) => {
                setDetail((prev) => (prev ? { ...prev, flow: updated } : prev));
                onWorktreeChanged?.();
                void loadAll();
              }}
            />
            <MessagesTimeline
              items={displayedMessages}
              liveTurn={liveTurn}
              emptyTitle="直接输入消息，开始普通对话"
              hostId={hostId}
              workspaceId={workspaceId}
              flowId={flowId}
              runtimeConfigs={runtimeConfigs}
              nativeSubagentRuns={sessionSnap.nativeSubagentRuns}
              onInspectSubagent={setInspectedSubagentId}
              onStopSubagent={stopSubagent}
              onEditHumanTurn={
                v3Actions.availability.canEditHumanTurn
                  ? v3Actions.requestEditHumanTurn
                  : undefined
              }
              onForkTurn={v3Actions.availability.canFork ? v3Actions.handleForkTurn : undefined}
              onUndoAssistantTurn={
                v3Actions.availability.canRewind
                  ? v3Actions.requestUndoAssistantTurn
                  : undefined
              }
              checkpointByTranscriptId={v3Actions.checkpointGateMap}
              hasNativeSession={sessionSnap.hasNativeSession}
            />
            <InlineApprovalDock
              hostId={hostId}
              workspaceId={workspaceId}
              approvals={detail?.approvals ?? []}
              onResolved={loadAll}
              onOpenApprovalCenter={onOpenApprovals}
              onInspectSubagent={setInspectedSubagentId}
              permissionScopeMode="session"
              hideNodeBadge
            />
            {inspectedSubagentId && (
              <SubagentDetailDrawer
                hostId={hostId}
                workspaceId={workspaceId}
                flowId={flowId}
                sessionKey={sessionKey}
                subagentId={inspectedSubagentId}
                portalContainer={drawerPortalEl}
                runs={nativeSubagentRunList}
                approvals={detail?.approvals ?? []}
                runtimeConfigs={runtimeConfigs}
                permissionScopeMode="session"
                onSelectSubagent={setInspectedSubagentId}
                onStopSubagent={stopSubagent}
                onApprovalResolved={loadAll}
                onClose={() => setInspectedSubagentId(null)}
              />
            )}
            <TurnDiffSheet
              variant="drawer"
              open={v3Actions.turnDiffDrawerOpen}
              portalContainer={drawerPortalEl}
              turnDiffs={sessionSnap.turnDiffs}
              loading={v3Actions.turnDiffsLoading}
              onRefresh={() => v3Actions.refreshTurnDiffs(false)}
              onClose={v3Actions.closeTurnDiffDrawer}
            />
            <ChatComposer
              hostId={hostId}
              workspaceId={workspaceId}
              flowId={flowId}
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
              flowScope="plain"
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
              isBusy={isBusy}
              queuedMessages={queuedMessages}
              queueHeld={queueHeld}
              onInterrupt={(force) => handleInterrupt(force)}
              onQueueMessage={handleQueueMessage}
              onSteerMessage={handleSteerMessage}
              onRemoveQueued={v3Actions.handleRemoveQueued}
              onPromoteQueuedToSteer={handlePromoteQueuedToSteer}
              onResumeQueue={v3Actions.handleResumeQueue}
              onClearQueue={v3Actions.handleClearQueue}
              onReorderQueued={v3Actions.handleReorderQueued}
              onUpdateQueued={v3Actions.handleUpdateQueued}
              onEnqueueNativeFollowup={v3Actions.handleEnqueueNativeFollowup}
              onConfigureQueue={v3Actions.handleConfigureQueue}
              configuringQueue={v3Actions.configuringQueue}
              nativeQueuedCount={v3Actions.nativeQueuedCount}
              canShowTurnDiff={v3Actions.canShowTurnDiff}
              turnDiffOpen={v3Actions.turnDiffDrawerOpen}
              turnDiffCount={v3Actions.latestTurnDiffFileCount}
              onOpenTurnDiff={v3Actions.toggleTurnDiffDrawer}
              draftKey={`plain:${sessionKey}`}
              showHandoffPicker={willSwitchRuntime}
              handoffMode={handoffMode}
              onSelectHandoffMode={setHandoffMode}
              contextUsage={sessionSnap.contextUsage}
              compactionStatus={sessionSnap.compactionStatus}
              autoCompactionEnabled={sessionSnap.autoCompactionEnabled}
              compacting={v3Actions.compacting}
              togglingAutoCompaction={v3Actions.togglingAutoCompaction}
              onCompactSession={v3Actions.handleCompactSession}
              onToggleAutoCompaction={v3Actions.handleToggleAutoCompaction}
              stagedRewind={sessionSnap.stagedRewind}
              stagedRewindBusy={v3Actions.stagedRewindBusy}
              onUnrevertStagedRewind={v3Actions.handleUnrevertStagedRewind}
              onCommitStagedRewind={v3Actions.handleCommitStagedRewind}
              canAskSideQuestion={v3Actions.availability.canAskSideQuestion}
              sideQuestionOpen={v3Actions.sideQuestionOpen}
              onToggleSideQuestion={v3Actions.toggleSideQuestion}
              composerAnchorRef={composerAnchorRef}
            />
          </div>
        </Sheet>
      )}

      {/* 双圆角 Sheet 之间的 8px 柔和拖拽缝隙 */}
      {browser.browserOpen && !browser.browserMaximized && (
        <SheetSplitResizer
          active={isResizing}
          ariaLabel="调整对话区与文件浏览器宽度"
          ariaValueNow={effectiveRightPaneWidth}
          ariaValueMin={MIN_RIGHT_PANE_WIDTH}
          onPointerDown={startResize}
          onDoubleClick={resetWidth}
          onKeyDown={handleResizerKeyDown}
        />
      )}

      {/* 右栏：文件浏览器独立圆角 Sheet */}
      {browser.browserOpen && (
        <Sheet
          className="zf-flow-browser-wrap"
          ariaLabel="文件浏览器"
          style={
            browser.browserMaximized
              ? { flex: "1 1 0", width: "100%" }
              : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
          }
        >
          <SheetHeader
            leadingSlot={browser.browserMaximized ? leadingSlot : undefined}
            reserveWindowControls
            className="zf-flow-browser-sheet-header"
          >
            <ContentBrowserTabBar
              tabs={browser.browserTabs}
              activeTabId={browser.activeBrowserTabId}
              maximized={browser.browserMaximized}
              onActivateTab={browser.activateTab}
              onCloseTab={browser.closeTab}
              onCloseOtherTabs={browser.closeOtherTabs}
              onCloseRightTabs={browser.closeRightTabs}
              onAddNewTab={browser.addNewTab}
              onToggleMaximize={() => browser.setBrowserMaximized((prev) => !prev)}
              onCollapse={() => {
                browser.setBrowserMaximized(false);
                browser.setBrowserOpen(false);
              }}
              actionsSlot={<PortsForwardPopover hostId={hostId} />}
            />
          </SheetHeader>
          <ContentBrowserPane
            hideTabBar
            tabs={browser.browserTabs}
            activeTabId={browser.activeBrowserTabId}
            maximized={browser.browserMaximized}
            onActivateTab={browser.activateTab}
            onCloseTab={browser.closeTab}
            onCloseOtherTabs={browser.closeOtherTabs}
            onCloseRightTabs={browser.closeRightTabs}
            onAddNewTab={browser.addNewTab}
            onToggleMaximize={() => browser.setBrowserMaximized((prev) => !prev)}
            onCollapse={() => {
              browser.setBrowserMaximized(false);
              browser.setBrowserOpen(false);
            }}
            renderTabContent={renderBrowserTabContent}
          />
        </Sheet>
      )}

      <RewindConfirmModal
        open={v3Actions.rewindModalOpen}
        rewindMode={v3Actions.availability.rewindMode}
        submitting={v3Actions.rewinding}
        onConfirm={v3Actions.confirmRewind}
        onClose={v3Actions.closeRewindModal}
      />

      <SideQuestionPopover
        open={v3Actions.sideQuestionOpen}
        sideQuestionMode={v3Actions.availability.sideQuestionMode}
        flowId={flowId}
        initialPrompt={v3Actions.sideQuestionInitial}
        anchorRef={composerAnchorRef}
        onAsk={v3Actions.submitSideQuestion}
        onClose={v3Actions.closeSideQuestion}
      />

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

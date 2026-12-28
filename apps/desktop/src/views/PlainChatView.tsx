import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MessageSquare, PanelRightOpen } from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import { BrowserNewTabPane } from "../components/browser/BrowserNewTabPane";
import {
  ContentBrowserPane,
  ContentBrowserTabBar,
} from "../components/browser/ContentBrowserPane";
import { useContentBrowserTabs, useSplitPaneWidth } from "../components/browser/useContentBrowserTabs";
import { WorkspaceFileTreePane } from "../components/browser/WorkspaceFileTreePane";
import { WorkspaceFileViewerPane } from "../components/browser/WorkspaceFileViewerPane";
import { WorkspaceTerminalPane } from "../components/browser/WorkspaceTerminalPane";
import { ChatComposer } from "../components/chat/ChatComposer";
import {
  MessagesTimeline,
  type UndoAssistantPayload,
} from "../components/chat/MessagesTimeline";
import {
  applyOrchestratorDeltaBatch,
  isOrchestratorDelta,
} from "../components/chat/liveTurnDelta";
import {
  latestTranscriptId,
  mergeOptimisticHumanMessage,
  type AgentStreamDeltaPayload,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type SlashCommandDef,
} from "../components/chat/chatTypes";
import { isSkillReloadCommand } from "../components/chat/composerSlashSearch";
import {
  Badge,
  Button,
  HorizontalScrollStrip,
  StatusBadge,
  TitlebarPortal,
  toast,
} from "../components/ui";
import type {
  ChatAttachmentUpload,
  FlowDetail,
  FlowRecord,
  RuntimeView,
  SlashCommandDescriptor,
  TranscriptItemRecord,
  WorkspaceRecord,
} from "../types";
import type { ContentBrowserTab } from "../components/browser/browserTypes";
import { getSessionDisplayTitle } from "../utils/sessionTitle";
import { resolveRuntimeDisplayName } from "../utils/runtimeDisplay";

interface Props {
  workspaceId: string;
  flowId: string;
  flow: FlowRecord;
  runtimeConfigs: RuntimeView[];
  activeWorkspace: WorkspaceRecord | null;
  isVisible?: boolean;
  onOpenSettings?: () => void;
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
 * 非工作流模式「普通对话」页：直接把用户消息透传给所选运行时的原生能力，
 * 不附加任何 Agent、Skill、Hook 或 MCP；复用主编排通道的 transcript、流式 delta 与会话事件。
 * 右侧内容浏览器仅开放工作区文件与终端（不含画布、交付件、节点轨迹等工作流特有面板）。
 */
export function PlainChatView({
  workspaceId,
  flowId,
  flow,
  runtimeConfigs,
  activeWorkspace,
  isVisible = true,
  onOpenSettings,
}: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [messages, setMessages] = useState<TranscriptItemRecord[]>([]);
  // 右侧内容浏览器（仅工作区文件 / 终端），宽度与标签状态均按会话独立
  const browser = useContentBrowserTabs({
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
  const [optimisticHuman, setOptimisticHuman] = useState<TranscriptItemRecord | null>(null);
  const [liveTurn, setLiveTurn] = useState<LiveStreamingTurn | null>(null);
  const [queuedMessages, setQueuedMessages] = useState<QueuedFollowupItem[]>([]);
  const [restoredDraft, setRestoredDraft] = useState<{
    id: number;
    text: string;
    attachments: ChatAttachment[];
  } | null>(null);
  const [runtimeChoice, setRuntimeChoice] = useState("");
  const [modelChoice, setModelChoice] = useState("");
  const [effortChoice, setEffortChoice] = useState("");
  const [providerCommands, setProviderCommands] = useState<SlashCommandDescriptor[]>([]);
  const [providerCommandsLoading, setProviderCommandsLoading] = useState(false);

  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);
  const rafIdRef = useRef<number | null>(null);
  const loadSeqRef = useRef(0);
  const detailRef = useRef<FlowDetail | null>(null);
  const interruptedByUserRef = useRef(false);
  const sendingChatRef = useRef(false);
  const stoppingRef = useRef(false);
  const runtimeChoiceInitedRef = useRef(false);
  // 发送时已有记录的最大 ID：用于识别真实落盘的用户消息是否已到达，避免与乐观消息重复渲染
  const optimisticAnchorIdRef = useRef(0);

  const cancelPendingDeltaFrame = useCallback(() => {
    if (rafIdRef.current !== null) {
      cancelAnimationFrame(rafIdRef.current);
      rafIdRef.current = null;
    }
    rafScheduledRef.current = false;
  }, []);

  const clearLiveState = useCallback(() => {
    pendingDeltasRef.current = pendingDeltasRef.current.filter((d) => !isOrchestratorDelta(d));
    if (pendingDeltasRef.current.length === 0) {
      cancelPendingDeltaFrame();
    }
    setLiveTurn(null);
  }, [cancelPendingDeltaFrame]);

  const loadAll = useCallback(async () => {
    const seq = ++loadSeqRef.current;
    const [d, orch] = await Promise.all([
      api.getFlowDetail(workspaceId, flowId),
      api.listTranscripts(flowId, "orchestrator"),
    ]);
    if (seq !== loadSeqRef.current) return;
    detailRef.current = d;
    setDetail(d);
    setMessages(orch);
    if (!d.orchestrator_busy && !sendingChatRef.current) {
      clearLiveState();
    }
  }, [workspaceId, flowId, clearLiveState]);

  // 首次进入时恢复会话默认运行时/模型：优先最近一条用户消息，其次创建会话时的选择，最后回退默认就绪运行时
  useEffect(() => {
    if (runtimeChoiceInitedRef.current || runtimeConfigs.length === 0 || messages.length === 0) {
      return;
    }
    const lastHuman = [...messages].reverse().find((m) => m.role === "human");
    if (!lastHuman?.runtime_id) return;
    const rt = runtimeConfigs.find((r) => r.runtime_id === lastHuman.runtime_id);
    if (!rt || !rt.enabled) return;
    runtimeChoiceInitedRef.current = true;
    setRuntimeChoice(rt.runtime_id);
    setModelChoice(lastHuman.model_id ?? rt.default_model ?? "");
    setEffortChoice(rt.default_reasoning_effort ?? "");
  }, [messages, runtimeConfigs]);

  // 新会话（尚无消息）：回退到默认就绪运行时
  useEffect(() => {
    if (runtimeChoiceInitedRef.current || runtimeConfigs.length === 0) return;
    if (messages.length > 0) return;
    const enabledConfigs = runtimeConfigs.filter((r) => r.enabled);
    const chosenRt =
      enabledConfigs.find(
        (r) => r.status === "ready" && (r.scan?.models.length ?? 0) > 0
      ) ??
      enabledConfigs.find((r) => r.status === "ready") ??
      enabledConfigs[0];
    if (!chosenRt) return;
    runtimeChoiceInitedRef.current = true;
    // 创建会话时显式选择的运行时/模型记录于 inputs_json，优先沿用
    let preferredRt: string | null = null;
    let preferredModel: string | null = null;
    try {
      const parsed = JSON.parse(flow.inputs_json) as Record<string, unknown>;
      if (typeof parsed.runtime_id === "string") preferredRt = parsed.runtime_id;
      if (typeof parsed.model_id === "string") preferredModel = parsed.model_id;
    } catch {
      // ignore malformed inputs_json
    }
    const target = preferredRt
      ? runtimeConfigs.find((r) => r.runtime_id === preferredRt && r.enabled) ?? chosenRt
      : chosenRt;
    const pickedModel =
      preferredModel ??
      target.default_model ??
      target.scan?.models.find((m) => m.is_default)?.id ??
      target.scan?.models[0]?.id ??
      "";
    const modelObj = target.scan?.models.find((m) => m.id === pickedModel);
    setRuntimeChoice(target.runtime_id);
    setModelChoice(pickedModel);
    setEffortChoice(target.default_reasoning_effort ?? modelObj?.default_reasoning_effort ?? "");
  }, [flow.inputs_json, messages.length, runtimeConfigs]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  useEffect(() => {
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
          if (orchBatch.length > 0) {
            const allowCreate = sendingChatRef.current || Boolean(detailRef.current?.orchestrator_busy);
            setLiveTurn((prev) => applyOrchestratorDeltaBatch(prev, orchBatch, allowCreate));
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
  }, [flowId, loadAll, cancelPendingDeltaFrame]);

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

  // 流式状态与后端繁忙快照的自愈对账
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
      optimisticAnchorIdRef.current = latestTranscriptId(messages);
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
          clearLiveState();
        }
      } finally {
        sendingChatRef.current = false;
        setOptimisticHuman(null);
        if (!detailRef.current?.orchestrator_busy) {
          clearLiveState();
        }
      }
    },
    [workspaceId, flowId, runtimeChoice, modelChoice, effortChoice, loadAll, loadRuntimeCommands, clearLiveState, messages]
  );

  // 回合结束后自动发送排队消息
  const isBusy = Boolean(detail?.orchestrator_busy);
  useEffect(() => {
    if (isBusy || sendingChatRef.current || queuedMessages.length === 0 || interruptedByUserRef.current) {
      return;
    }
    const [nextItem, ...rest] = queuedMessages;
    setQueuedMessages(rest);
    void handleSendChat({ text: nextItem.text, attachments: nextItem.attachments });
  }, [isBusy, queuedMessages, handleSendChat]);

  const handleInterrupt = async () => {
    if (stoppingRef.current) return;
    stoppingRef.current = true;
    interruptedByUserRef.current = true;
    try {
      await api.interruptOrchestrator(workspaceId, flowId);
      pendingDeltasRef.current = [];
      cancelPendingDeltaFrame();
      setLiveTurn(null);
      toast.info("已停止当前回复");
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
            // ignore missing attachment and drop it from resend
          }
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

  const handleQueueMessage = (payload: { text: string; attachments: ChatAttachment[] }) => {
    setQueuedMessages((prev) => [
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
    interruptedByUserRef.current = false;
    if (!detailRef.current?.orchestrator_busy) {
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

  // 普通对话不拦截任何斜杠指令：除 `/clear`（由输入框 onClearSession 本地处理）外全部原样透传给底层运行时
  const handleExecuteSlash = useCallback((_cmd: SlashCommandDef): boolean => false, []);

  const handleClearSession = async () => {
    try {
      await api.clearOrchestratorSession(workspaceId, flowId);
      setQueuedMessages([]);
      await loadAll();
      toast.ok("已开启新会话，后续消息将使用全新运行时上下文");
    } catch (e) {
      toast.err(String(e));
    }
  };

  const title = useMemo(() => getSessionDisplayTitle(flow), [flow]);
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
    () => mergeOptimisticHumanMessage(messages, optimisticHuman, optimisticAnchorIdRef.current),
    [messages, optimisticHuman]
  );

  const showChatPane = !browser.browserOpen || !browser.browserMaximized;

  const renderBrowserTabContent = (tabItem: ContentBrowserTab, tabActive: boolean) => {
    switch (tabItem.kind) {
      case "files":
        return (
          <WorkspaceFileTreePane
            key={activeWorkspace?.root_path ?? "empty"}
            rootPath={activeWorkspace?.root_path ?? ""}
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
            isActive={isVisible && browser.browserOpen && tabActive}
            onNewTerminal={browser.addTerminalTab}
          />
        );
      case "newtab":
        return (
          <BrowserNewTabPane
            rootPath={activeWorkspace?.root_path ?? ""}
            artifactCount={0}
            coreTabKinds={["files", "terminal"]}
            onOpenCoreTab={(kind) => browser.replaceNewTabOrOpen(tabItem.id, { mode: "core", kind })}
            onOpenTraceNode={() => {}}
            onOpenFile={(filePath, relPath) =>
              browser.replaceNewTabOrOpen(tabItem.id, { mode: "file", filePath, relPath })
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
      {/* 顶栏：会话类型、标题与生成状态（左）+ 内容浏览器标签栏（右），融入原生窗口顶栏 */}
      <TitlebarPortal active={isVisible}>
        <div className="zf-titlebar-flow-bar" data-tauri-drag-region>
          {showChatPane && (
            <div className="zf-titlebar-flow-chat" data-tauri-drag-region>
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
                  {isBusy ? (
                    <StatusBadge status="running" />
                  ) : (
                    <span className="zf-mono zf-text-xs zf-text-muted zf-truncate">
                      {runtimeLabel}
                      {modelLabel ? ` · ${modelLabel}` : ""}
                    </span>
                  )}
                </div>
              </HorizontalScrollStrip>

              <div className="zf-flow-chat-header-right" data-tauri-drag-region>
                {activeWorkspace?.name ? (
                  <span
                    className="zf-text-xs zf-text-muted zf-truncate"
                    title={`工作目录：${activeWorkspace.root_path}`}
                    data-tauri-drag-region
                  >
                    {activeWorkspace.name}
                  </span>
                ) : null}
                {!browser.browserOpen && (
                  <Button
                    variant="ghost"
                    size="icon"
                    title="打开文件浏览器"
                    aria-label="打开文件浏览器"
                    onClick={() => browser.setBrowserOpen(true)}
                  >
                    <PanelRightOpen size={14} strokeWidth={1.6} />
                  </Button>
                )}
              </div>
            </div>
          )}

          {browser.browserOpen && (
            <div
              className="zf-titlebar-flow-browser"
              data-tauri-drag-region
              style={
                browser.browserMaximized
                  ? { flex: "1 1 0", minWidth: 0 }
                  : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
              }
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
              />
            </div>
          )}
        </div>
      </TitlebarPortal>

      {/* 左栏：对话主区域 */}
      {showChatPane && (
        <section className="zf-flow-chat-pane zf-plain-chat-pane" aria-label="普通对话">
          <div className="zf-flow-chat-body">
            <MessagesTimeline
              items={displayedMessages}
              liveTurn={liveTurn}
              emptyTitle="直接输入消息，开始与运行时原生能力对话"
              workspaceId={workspaceId}
              flowId={flowId}
              runtimeConfigs={runtimeConfigs}
              onEditHumanTurn={handleEditHumanTurn}
              onUndoAssistantTurn={handleUndoAssistantTurn}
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
              isBusy={isBusy}
              queuedMessages={queuedMessages}
              onInterrupt={() => void handleInterrupt()}
              onQueueMessage={handleQueueMessage}
              onSteerMessage={handleSteerMessage}
              onRemoveQueued={(id) => setQueuedMessages((prev) => prev.filter((q) => q.id !== id))}
              onPromoteQueuedToSteer={handlePromoteQueuedToSteer}
            />
          </div>
        </section>
      )}

      {/* 极细发丝线拖拽分隔条（0px 净布局宽，与顶栏标签栏的 border-left 逐像素重合） */}
      {browser.browserOpen && !browser.browserMaximized && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="调整对话区与文件浏览器宽度"
          aria-valuenow={effectiveRightPaneWidth}
          aria-valuemin={MIN_RIGHT_PANE_WIDTH}
          tabIndex={0}
          title="拖拽调整宽度（双击重置）"
          className={`zf-split-resizer ${isResizing ? "is-dragging" : ""}`.trim()}
          onPointerDown={startResize}
          onDoubleClick={resetWidth}
          onKeyDown={handleResizerKeyDown}
        />
      )}

      {/* 右栏：文件浏览器（工作区文件 / 终端 / 文件预览） */}
      {browser.browserOpen && (
        <div
          className="zf-flow-browser-wrap"
          style={
            browser.browserMaximized
              ? { flex: "1 1 0", width: "100%" }
              : { flex: `0 0 ${effectiveRightPaneWidth}px`, width: effectiveRightPaneWidth }
          }
        >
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
        </div>
      )}
    </div>
  );
}

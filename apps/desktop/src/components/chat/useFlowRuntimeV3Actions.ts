/**
 * Phase 3A 原生会话动作共享控制器 Hook（`useFlowRuntimeV3Actions`）。
 *
 * 供 `PlainChatView` 与 `FlowDetailView` 复用，消除跨视图重复逻辑并守住单文件行数棘轮：
 * - 单调水位水合 `getFlowRuntimeV3State`（防止陈旧异步快照覆盖实时流式上下文占用）；
 * - 原生上下文压缩（`compactOrchestratorSession`）与自动压缩开关（`setOrchestratorAutoCompaction`）；
 * - 3 级原生回退确认与执行（`apply` / `stage` / `unrevert` / `commit`，`rewind=none` 彻底禁用回退与编辑重发）；
 * - 原生会话分叉（Workflow & PlainChat 统一走 `forkOrchestratorTurn` 并导航至新分支）；
 * - `/btw` 支线问答浮层状态与并发提问调用（零写主会话存储）。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { api } from "../../api";
import { useI18n } from "../../i18n";
import type {
  ChatAttachmentUpload,
  FlowRecord,
  HostId,
  RewindAction,
  RuntimeCapability,
  RuntimeView,
  SideQuestionOutcome,
  SideQuestionTurn,
} from "../../types";
import { toast } from "../ui";
import type { ChatAttachment } from "./chatTypes";
import type { ConfigureQueuePayload } from "./ComposerQueueTray";
import {
  getFlowRuntimeV3StreamSeq,
  getFlowSessionSnapshot,
  setQueuedMessages as storeSetQueuedMessages,
  storeApplyRuntimeV3Delta,
  storeClearQueuedMessages,
  storeHydrateRuntimeV3State,
  storeHydrateTurnDiffs,
  storeReorderQueuedMessage,
  storeSetQueueHeld,
  storeUpdateQueuedMessage,
  type FlowSessionSnapshot,
} from "./flowSessionStore";
import type { UndoAssistantPayload } from "./MessagesTimeline";
import {
  createStickyForceTracker,
  resolveTimelineActionAvailability,
  shouldShowTurnDiffEntry,
  type StickyForceTracker,
} from "./runtimeV3Capabilities";
import { resolveTurnDiffFiles } from "./TurnDiffSheet";
import type { SideQuestionInitialPrompt } from "./SideQuestionPopover";

export { resolveTimelineActionAvailability };

type HostApiClient = ReturnType<typeof api.forHost>;

type PendingRewindRequest =
  | {
      kind: "undo";
      payload: UndoAssistantPayload;
      targetTranscriptId: number;
    }
  | {
      kind: "edit";
      transcriptItemId: number;
      newText: string;
      attachments: ChatAttachment[];
      resolveEdit?: (confirmed: boolean) => void;
    };

export interface UseFlowRuntimeV3ActionsParams {
  hostId: HostId;
  hostApi: HostApiClient;
  hostPhase: string;
  workspaceId: string;
  flowId: string;
  sessionKey: string;
  runtimeConfigs: RuntimeView[];
  runtimeChoice: string;
  sessionSnap: FlowSessionSnapshot;
  onReloadSession: () => Promise<void>;
  onRestoreDraft: (draft: { id: number; text: string; attachments: ChatAttachment[] }) => void;
  onResendEdited: (payload: { text: string; attachments: ChatAttachment[] }) => Promise<void>;
  isBusy?: boolean;
  onBeforeRewind?: () => void;
  onFlowForked?: (flow: FlowRecord, hostId: HostId) => void;
}

function toV3AttachmentUploads(attachments: ChatAttachment[]): ChatAttachmentUpload[] {
  return attachments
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
}

export function useFlowRuntimeV3Actions({
  hostId,
  hostApi,
  hostPhase,
  workspaceId,
  flowId,
  sessionKey,
  runtimeConfigs,
  runtimeChoice,
  sessionSnap,
  onReloadSession,
  onRestoreDraft,
  onResendEdited,
  isBusy = false,
  onBeforeRewind,
  onFlowForked,
}: UseFlowRuntimeV3ActionsParams) {
  const { t } = useI18n();
  const [v3StateLoaded, setV3StateLoaded] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const [togglingAutoCompaction, setTogglingAutoCompaction] = useState(false);
  const [pendingRewind, setPendingRewind] = useState<PendingRewindRequest | null>(null);
  const [rewinding, setRewinding] = useState(false);
  const [stagedRewindBusy, setStagedRewindBusy] = useState(false);
  const [sideQuestionOpen, setSideQuestionOpen] = useState(false);
  const [sideQuestionInitial, setSideQuestionInitial] = useState<SideQuestionInitialPrompt | null>(
    null
  );
  const [turnDiffDrawerOpen, setTurnDiffDrawerOpen] = useState(false);
  const [turnDiffsLoading, setTurnDiffsLoading] = useState(false);
  const [configuringQueue, setConfiguringQueue] = useState(false);
  const [nativeQueuedCount, setNativeQueuedCount] = useState(0);

  const activeSessionKeyRef = useRef(sessionKey);
  const forceTrackerRef = useRef<StickyForceTracker>(createStickyForceTracker());
  const pendingRewindRef = useRef<PendingRewindRequest | null>(null);
  const sidePromptSeqRef = useRef(0);
  const mountedRef = useRef(true);

  pendingRewindRef.current = pendingRewind;

  const settlePendingEdit = useCallback((confirmed: boolean) => {
    const cur = pendingRewindRef.current;
    if (cur && cur.kind === "edit" && cur.resolveEdit) {
      const resolve = cur.resolveEdit;
      cur.resolveEdit = undefined;
      resolve(confirmed);
    }
  }, []);

  useEffect(() => {
    activeSessionKeyRef.current = sessionKey;
    forceTrackerRef.current.reset();
    settlePendingEdit(false);
    setV3StateLoaded(false);
    setPendingRewind(null);
    setSideQuestionOpen(false);
    setSideQuestionInitial(null);
    setTurnDiffDrawerOpen(false);
    setTurnDiffsLoading(false);
    setNativeQueuedCount(0);
  }, [sessionKey, settlePendingEdit]);

  // 回合空闲后归零运行时原生跟进队列本地计数
  useEffect(() => {
    if (!isBusy) {
      setNativeQueuedCount(0);
    }
  }, [isBusy]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      settlePendingEdit(false);
    };
  }, [settlePendingEdit]);

  const activeCapabilities = useMemo<RuntimeCapability | null>(() => {
    const rt = runtimeConfigs.find((r) => r.runtime_id === runtimeChoice);
    return rt?.scan?.capabilities ?? null;
  }, [runtimeConfigs, runtimeChoice]);

  // 首帧快照尚未返回前不误隐藏有效按钮，但能力位本身（如 rewind=none / supports_fork=false）立即生效
  const checkpointGateMap = v3StateLoaded ? sessionSnap.checkpointByTranscriptId : undefined;

  const availability = useMemo(
    () =>
      resolveTimelineActionAvailability(
        activeCapabilities,
        sessionSnap.hasNativeSession,
        checkpointGateMap
      ),
    [activeCapabilities, sessionSnap.hasNativeSession, checkpointGateMap]
  );

  // 运行时切换或能力降级时，立即收起不再受支持的回退弹窗或支线浮层
  useEffect(() => {
    if (!availability.canRewind && pendingRewind !== null) {
      settlePendingEdit(false);
      setPendingRewind(null);
    }
  }, [availability.canRewind, pendingRewind, settlePendingEdit]);

  const canShowTurnDiff = useMemo(
    () => shouldShowTurnDiffEntry(activeCapabilities, sessionSnap.turnDiffs.length),
    [activeCapabilities, sessionSnap.turnDiffs.length]
  );

  const latestTurnDiffFileCount = useMemo(() => {
    const latest = sessionSnap.turnDiffs[sessionSnap.turnDiffs.length - 1] ?? null;
    return resolveTurnDiffFiles(latest).length;
  }, [sessionSnap.turnDiffs]);

  useEffect(() => {
    if (!availability.canAskSideQuestion && sideQuestionOpen) {
      setSideQuestionOpen(false);
      setSideQuestionInitial(null);
    }
  }, [availability.canAskSideQuestion, sideQuestionOpen]);

  useEffect(() => {
    if (!canShowTurnDiff && turnDiffDrawerOpen) {
      setTurnDiffDrawerOpen(false);
    }
  }, [canShowTurnDiff, turnDiffDrawerOpen]);

  const refreshTurnDiffs = useCallback(
    async (force = false) => {
      if (!flowId) return;
      const reqKey = sessionKey;
      const snapshotSeq = getFlowRuntimeV3StreamSeq(reqKey);
      setTurnDiffsLoading(true);
      try {
        const diffs = await hostApi.getSessionTurnDiffs(flowId);
        if (!mountedRef.current || activeSessionKeyRef.current !== reqKey) {
          return;
        }
        storeHydrateTurnDiffs(reqKey, Array.isArray(diffs) ? diffs : [], { force, snapshotSeq });
      } catch {
        // 静默容错，保留现有已收到的流式 Diff 记录
      } finally {
        if (mountedRef.current && activeSessionKeyRef.current === reqKey) {
          setTurnDiffsLoading(false);
        }
      }
    },
    [flowId, hostApi, sessionKey]
  );

  const refreshRuntimeV3State = useCallback(
    async (force = false) => {
      if (!flowId) return;
      const reqKey = sessionKey;
      const { seq } = forceTrackerRef.current.begin(force);
      const snapshotSeq = getFlowRuntimeV3StreamSeq(reqKey);
      try {
        const state = await hostApi.getFlowRuntimeV3State(flowId);
        if (!mountedRef.current || activeSessionKeyRef.current !== reqKey) {
          return;
        }
        // 仅当本请求仍是最新序号时消费粘性 force 标记，防止并发 flow-updated 冲掉 /clear 或回退重置
        const appliedForce = forceTrackerRef.current.consumeIfLatest(seq);
        if (appliedForce === null) {
          return;
        }
        storeHydrateRuntimeV3State(reqKey, state, { force: appliedForce, snapshotSeq });
        setV3StateLoaded(true);
        if (appliedForce) {
          // /clear 或回退完成后同步清理或重拉最新轮次 Diff，杜绝残留失效变更
          void refreshTurnDiffs(true);
        }
      } catch {
        // 静默容错，不阻塞主对话加载（保留挂起 force 标记供下次刷新重试）
      }
    },
    [flowId, hostApi, sessionKey, refreshTurnDiffs]
  );

  useEffect(() => {
    if (hostPhase === "connected" && flowId) {
      void refreshRuntimeV3State(false);
      void refreshTurnDiffs(false);
    }
  }, [hostPhase, flowId, refreshRuntimeV3State, refreshTurnDiffs]);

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
            const loaded = await hostApi.getChatAttachment(workspaceId, flowId, att.relative_path);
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
              for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
              out.push({
                ...att,
                dataBase64: btoa(bin),
                textPreview: loaded.content,
              });
              continue;
            }
          } catch {
            // 原附件文件缺失时降级跳过
          }
        }
        if (att.textPreview !== undefined) {
          const bytes = new TextEncoder().encode(att.textPreview);
          let bin = "";
          for (let i = 0; i < bytes.length; i += 1) bin += String.fromCharCode(bytes[i]);
          out.push({ ...att, dataBase64: btoa(bin) });
        }
      }
      return out;
    },
    [hostApi, workspaceId, flowId]
  );

  const handleCompactSession = useCallback(
    async (instructions?: string | null): Promise<boolean> => {
      if (!flowId || compacting) return false;
      const cleanInstructions = instructions?.trim() || null;
      setCompacting(true);
      try {
        await hostApi.compactOrchestratorSession(flowId, cleanInstructions);
        toast.ok(t("runtimeV3.compaction.completed"));
        await refreshRuntimeV3State(false);
        return true;
      } catch (err) {
        const errMsg = err instanceof Error ? err.message : String(err);
        // 若流式压缩状态仍停留在 started/delta，补写 failed 终态，防止进度环按钮永久旋转
        const curPhase = getFlowSessionSnapshot(sessionKey).compactionStatus?.phase;
        if (curPhase === "started" || curPhase === "delta") {
          storeApplyRuntimeV3Delta(sessionKey, {
            flow_id: flowId,
            channel: "orchestrator",
            node_key: "_orchestrator",
            role: "compaction_status",
            runtime_id: runtimeChoice || "runtime",
            model_id: null,
            call_id: null,
            tool_name: null,
            tool_input: null,
            is_error: true,
            content: JSON.stringify({
              phase: "failed",
              summary: null,
              error: errMsg,
              pre_tokens: null,
              post_tokens: null,
              updated_at: new Date().toISOString(),
            }),
            subagent_id: null,
          });
        }
        toast.err(errMsg);
        return false;
      } finally {
        if (mountedRef.current) {
          setCompacting(false);
        }
      }
    },
    [flowId, compacting, hostApi, refreshRuntimeV3State, sessionKey, runtimeChoice, t]
  );

  const handleToggleAutoCompaction = useCallback(
    async (enabled: boolean) => {
      if (!flowId || togglingAutoCompaction) return;
      setTogglingAutoCompaction(true);
      try {
        await hostApi.setOrchestratorAutoCompaction(flowId, enabled);
        await refreshRuntimeV3State(false);
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) {
          setTogglingAutoCompaction(false);
        }
      }
    },
    [flowId, togglingAutoCompaction, hostApi, refreshRuntimeV3State]
  );

  const requestUndoAssistantTurn = useCallback(
    (payload: UndoAssistantPayload) => {
      if (!availability.canRewind) return;
      const targetTranscriptId =
        payload.nextTurnId ?? payload.prevHumanTurn?.id ?? payload.assistantTurnId;
      if (targetTranscriptId <= 0) return;
      settlePendingEdit(false);
      setPendingRewind({ kind: "undo", payload, targetTranscriptId });
    },
    [availability.canRewind, settlePendingEdit]
  );

  const requestEditHumanTurn = useCallback(
    (
      transcriptItemId: number,
      newText: string,
      attachments: ChatAttachment[]
    ): Promise<boolean> => {
      if (!availability.canEditHumanTurn || transcriptItemId <= 0) {
        return Promise.resolve(false);
      }
      settlePendingEdit(false);
      return new Promise<boolean>((resolve) => {
        setPendingRewind({
          kind: "edit",
          transcriptItemId,
          newText,
          attachments,
          resolveEdit: resolve,
        });
      });
    },
    [availability.canEditHumanTurn, settlePendingEdit]
  );

  const closeRewindModal = useCallback(() => {
    if (!rewinding) {
      settlePendingEdit(false);
      setPendingRewind(null);
    }
  }, [rewinding, settlePendingEdit]);

  const confirmRewind = useCallback(
    async (revertFiles: boolean) => {
      const req = pendingRewind;
      if (!req || rewinding || !availability.canRewind) return;
      const effectiveRevertFiles = availability.canRevertFiles ? Boolean(revertFiles) : false;
      const action: RewindAction =
        availability.canStageRewind && req.kind === "undo" ? "stage" : "apply";
      const targetId = req.kind === "undo" ? req.targetTranscriptId : req.transcriptItemId;

      storeSetQueueHeld(sessionKey, true);
      onBeforeRewind?.();
      setRewinding(true);
      try {
        // 回退并重发/撤回前提前水合原附件，避免回退清理记录后丢失读取路径
        let hydratedEditAttachments: ChatAttachment[] = [];
        let hydratedRestoreAttachments: ChatAttachment[] = [];
        if (req.kind === "edit") {
          hydratedEditAttachments = await hydrateAttachmentsForResend(req.attachments);
        } else if (req.payload.nextTurnId === null && req.payload.prevHumanTurn) {
          hydratedRestoreAttachments = await hydrateAttachmentsForResend(
            req.payload.prevHumanTurn.attachments
          );
        }

        const outcome = await hostApi.rewindOrchestratorTurnV3(
          flowId,
          targetId,
          effectiveRevertFiles,
          action
        );

        if (outcome.staged) {
          await refreshRuntimeV3State(true);
          setPendingRewind(null);
          toast.info(outcome.summary?.trim() || t("runtimeV3.rewind.stagedNotice"));
          return;
        }

        storeClearQueuedMessages(sessionKey);
        setPendingRewind(null);

        if (req.kind === "undo") {
          if (req.payload.nextTurnId === null && req.payload.prevHumanTurn) {
            onRestoreDraft({
              id: Date.now(),
              text: req.payload.prevHumanTurn.content,
              attachments: hydratedRestoreAttachments,
            });
          }
          toast.ok(
            outcome.summary?.trim() ||
              (outcome.deleted_transcript_count > 0
                ? t("runtimeV3.rewind.rewoundCount", { count: outcome.deleted_transcript_count })
                : t("runtimeV3.rewind.confirm"))
          );
          await refreshRuntimeV3State(true);
          await onReloadSession();
          return;
        }

        // 回退已真实生效，此时通知行内编辑器关闭并重发编辑后的消息
        if (req.resolveEdit) {
          const resolve = req.resolveEdit;
          req.resolveEdit = undefined;
          resolve(true);
        }
        await refreshRuntimeV3State(true);
        await onReloadSession();
        await onResendEdited({
          text: req.newText,
          attachments: hydratedEditAttachments,
        });
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) {
          setRewinding(false);
        }
      }
    },
    [
      pendingRewind,
      rewinding,
      availability.canRewind,
      availability.canRevertFiles,
      availability.canStageRewind,
      onBeforeRewind,
      hydrateAttachmentsForResend,
      hostApi,
      flowId,
      refreshRuntimeV3State,
      sessionKey,
      onRestoreDraft,
      onReloadSession,
      onResendEdited,
      t,
    ]
  );

  const handleUnrevertStagedRewind = useCallback(async () => {
    const staged = sessionSnap.stagedRewind;
    if (!staged || stagedRewindBusy) return;
    setStagedRewindBusy(true);
    try {
      const outcome = await hostApi.rewindOrchestratorTurnV3(
        flowId,
        staged.target_transcript_id,
        false,
        "unrevert"
      );
      await refreshRuntimeV3State(true);
      await onReloadSession();
      toast.ok(outcome.summary?.trim() || t("runtimeV3.rewind.unrevert"));
    } catch (err) {
      toast.err(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current) {
        setStagedRewindBusy(false);
      }
    }
  }, [sessionSnap.stagedRewind, stagedRewindBusy, hostApi, flowId, refreshRuntimeV3State, onReloadSession, t]);

  const handleCommitStagedRewind = useCallback(async () => {
    const staged = sessionSnap.stagedRewind;
    if (!staged || stagedRewindBusy) return;
    storeSetQueueHeld(sessionKey, true);
    onBeforeRewind?.();
    setStagedRewindBusy(true);
    try {
      const outcome = await hostApi.rewindOrchestratorTurnV3(
        flowId,
        staged.target_transcript_id,
        staged.revert_files,
        "commit"
      );
      storeClearQueuedMessages(sessionKey);
      await refreshRuntimeV3State(true);
      await onReloadSession();
      toast.ok(outcome.summary?.trim() || t("runtimeV3.rewind.commit"));
    } catch (err) {
      toast.err(err instanceof Error ? err.message : String(err));
    } finally {
      if (mountedRef.current) {
        setStagedRewindBusy(false);
      }
    }
  }, [
    sessionSnap.stagedRewind,
    stagedRewindBusy,
    onBeforeRewind,
    hostApi,
    flowId,
    sessionKey,
    refreshRuntimeV3State,
    onReloadSession,
    t,
  ]);

  const handleForkTurn = useCallback(
    async (transcriptItemId: number) => {
      if (!availability.canFork || transcriptItemId <= 0) return;
      try {
        const forked = await hostApi.forkOrchestratorTurn(workspaceId, flowId, transcriptItemId);
        toast.ok(t("runtimeV3.fork.created"));
        onFlowForked?.(forked, hostId);
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
      }
    },
    [availability.canFork, hostApi, workspaceId, flowId, onFlowForked, hostId, t]
  );

  const openSideQuestion = useCallback((initialQuestion?: string) => {
    setSideQuestionOpen(true);
    const trimmed = initialQuestion?.trim() ?? "";
    if (trimmed) {
      sidePromptSeqRef.current += 1;
      setSideQuestionInitial({ id: sidePromptSeqRef.current, question: trimmed });
    }
  }, []);

  const closeSideQuestion = useCallback(() => {
    setSideQuestionOpen(false);
    setSideQuestionInitial(null);
  }, []);

  const toggleSideQuestion = useCallback(() => {
    if (sideQuestionOpen) {
      setSideQuestionOpen(false);
      setSideQuestionInitial(null);
      return;
    }
    setSideQuestionOpen(true);
  }, [sideQuestionOpen]);

  const submitSideQuestion = useCallback(
    async (question: string, history: SideQuestionTurn[]): Promise<SideQuestionOutcome> =>
      hostApi.askSideQuestion(flowId, question, history),
    [hostApi, flowId]
  );

  const openTurnDiffDrawer = useCallback(() => {
    if (!canShowTurnDiff) return;
    setTurnDiffDrawerOpen(true);
    void refreshTurnDiffs(false);
  }, [canShowTurnDiff, refreshTurnDiffs]);

  const closeTurnDiffDrawer = useCallback(() => {
    setTurnDiffDrawerOpen(false);
  }, []);

  const toggleTurnDiffDrawer = useCallback(() => {
    if (turnDiffDrawerOpen) {
      setTurnDiffDrawerOpen(false);
      return;
    }
    if (!canShowTurnDiff) return;
    setTurnDiffDrawerOpen(true);
    void refreshTurnDiffs(false);
  }, [turnDiffDrawerOpen, canShowTurnDiff, refreshTurnDiffs]);

  const handleResumeQueue = useCallback(() => {
    storeSetQueueHeld(sessionKey, false);
  }, [sessionKey]);

  const handleClearQueue = useCallback(() => {
    storeClearQueuedMessages(sessionKey);
  }, [sessionKey]);

  const handleReorderQueued = useCallback(
    (id: string, direction: "up" | "down") => {
      storeReorderQueuedMessage(sessionKey, id, direction);
    },
    [sessionKey]
  );

  const handleUpdateQueued = useCallback(
    (id: string, nextText: string) => {
      storeUpdateQueuedMessage(sessionKey, id, nextText);
      if (getFlowSessionSnapshot(sessionKey).queuedMessages.length === 0) {
        storeSetQueueHeld(sessionKey, false);
      }
    },
    [sessionKey]
  );

  const handleRemoveQueued = useCallback(
    (id: string) => {
      storeSetQueuedMessages(sessionKey, (prev) => prev.filter((q) => q.id !== id));
      if (getFlowSessionSnapshot(sessionKey).queuedMessages.length === 0) {
        storeSetQueueHeld(sessionKey, false);
      }
    },
    [sessionKey]
  );

  const handleEnqueueNativeFollowup = useCallback(
    async (payload: { text: string; attachments: ChatAttachment[] }): Promise<boolean> => {
      if (!flowId) return false;
      const cleanText = payload.text.trim();
      const uploads = toV3AttachmentUploads(payload.attachments);
      if (!cleanText && uploads.length === 0) {
        toast.warn(t("runtimeV3.queue.emptyMessage"));
        return false;
      }
      try {
        await hostApi.enqueueNativeFollowup(flowId, cleanText, uploads);
        if (mountedRef.current && activeSessionKeyRef.current === sessionKey) {
          setNativeQueuedCount((prev) => prev + 1);
        }
        toast.ok(t("runtimeV3.queue.enqueueNative"));
        return true;
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
        return false;
      }
    },
    [flowId, hostApi, sessionKey, t]
  );

  const handleConfigureQueue = useCallback(
    async (payload: ConfigureQueuePayload) => {
      if (!flowId || configuringQueue) return;
      setConfiguringQueue(true);
      try {
        await hostApi.configureNativeQueue(
          flowId,
          payload.steeringMode ?? null,
          payload.followupMode ?? null,
          Boolean(payload.clear)
        );
        if (payload.clear && mountedRef.current && activeSessionKeyRef.current === sessionKey) {
          setNativeQueuedCount(0);
          toast.ok(t("runtimeV3.queue.clearRuntimeQueue"));
        }
        await refreshRuntimeV3State(false);
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) {
          setConfiguringQueue(false);
        }
      }
    },
    [flowId, configuringQueue, hostApi, sessionKey, refreshRuntimeV3State, t]
  );

  return {
    activeCapabilities,
    availability,
    canShowTurnDiff,
    latestTurnDiffFileCount,
    checkpointGateMap,
    compacting,
    togglingAutoCompaction,
    rewindModalOpen: pendingRewind !== null,
    rewinding,
    stagedRewindBusy,
    sideQuestionOpen,
    sideQuestionInitial,
    turnDiffDrawerOpen,
    turnDiffsLoading,
    configuringQueue,
    nativeQueuedCount,
    refreshRuntimeV3State,
    refreshTurnDiffs,
    handleCompactSession,
    handleToggleAutoCompaction,
    requestUndoAssistantTurn,
    requestEditHumanTurn,
    closeRewindModal,
    confirmRewind,
    handleUnrevertStagedRewind,
    handleCommitStagedRewind,
    handleForkTurn,
    openSideQuestion,
    closeSideQuestion,
    toggleSideQuestion,
    submitSideQuestion,
    openTurnDiffDrawer,
    closeTurnDiffDrawer,
    toggleTurnDiffDrawer,
    handleResumeQueue,
    handleClearQueue,
    handleReorderQueued,
    handleUpdateQueued,
    handleRemoveQueued,
    handleEnqueueNativeFollowup,
    handleConfigureQueue,
  };
}

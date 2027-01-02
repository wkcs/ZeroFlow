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
import {
  getFlowRuntimeV3StreamSeq,
  setQueuedMessages as storeSetQueuedMessages,
  storeHydrateRuntimeV3State,
  type FlowSessionSnapshot,
} from "./flowSessionStore";
import type { UndoAssistantPayload } from "./MessagesTimeline";
import { resolveTimelineActionAvailability } from "./runtimeV3Capabilities";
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
  onBeforeRewind?: () => void;
  onFlowForked?: (flow: FlowRecord, hostId: HostId) => void;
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

  const activeSessionKeyRef = useRef(sessionKey);
  const hydrateSeqRef = useRef(0);
  const sidePromptSeqRef = useRef(0);
  const mountedRef = useRef(true);

  useEffect(() => {
    activeSessionKeyRef.current = sessionKey;
    setV3StateLoaded(false);
    setPendingRewind(null);
    setSideQuestionOpen(false);
    setSideQuestionInitial(null);
  }, [sessionKey]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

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
      setPendingRewind(null);
    }
  }, [availability.canRewind, pendingRewind]);

  useEffect(() => {
    if (!availability.canAskSideQuestion && sideQuestionOpen) {
      setSideQuestionOpen(false);
      setSideQuestionInitial(null);
    }
  }, [availability.canAskSideQuestion, sideQuestionOpen]);

  const refreshRuntimeV3State = useCallback(
    async (force = false) => {
      if (!flowId) return;
      const reqKey = sessionKey;
      const seq = ++hydrateSeqRef.current;
      const snapshotSeq = getFlowRuntimeV3StreamSeq(reqKey);
      try {
        const state = await hostApi.getFlowRuntimeV3State(flowId);
        if (!mountedRef.current || seq !== hydrateSeqRef.current || activeSessionKeyRef.current !== reqKey) {
          return;
        }
        storeHydrateRuntimeV3State(reqKey, state, { force, snapshotSeq });
        setV3StateLoaded(true);
      } catch {
        // 静默容错，不阻塞主对话加载
      }
    },
    [flowId, hostApi, sessionKey]
  );

  useEffect(() => {
    if (hostPhase === "connected" && flowId) {
      void refreshRuntimeV3State(false);
    }
  }, [hostPhase, flowId, refreshRuntimeV3State]);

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
    async (instructions?: string | null) => {
      if (!flowId || compacting) return;
      const cleanInstructions = instructions?.trim() || null;
      setCompacting(true);
      try {
        await hostApi.compactOrchestratorSession(flowId, cleanInstructions);
        toast.ok(t("runtimeV3.compaction.completed"));
        await refreshRuntimeV3State(false);
      } catch (err) {
        toast.err(err instanceof Error ? err.message : String(err));
      } finally {
        if (mountedRef.current) {
          setCompacting(false);
        }
      }
    },
    [flowId, compacting, hostApi, refreshRuntimeV3State, t]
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
      setPendingRewind({ kind: "undo", payload, targetTranscriptId });
    },
    [availability.canRewind]
  );

  const requestEditHumanTurn = useCallback(
    (transcriptItemId: number, newText: string, attachments: ChatAttachment[]) => {
      if (!availability.canEditHumanTurn || transcriptItemId <= 0) return;
      setPendingRewind({
        kind: "edit",
        transcriptItemId,
        newText,
        attachments,
      });
    },
    [availability.canEditHumanTurn]
  );

  const closeRewindModal = useCallback(() => {
    if (!rewinding) {
      setPendingRewind(null);
    }
  }, [rewinding]);

  const confirmRewind = useCallback(
    async (revertFiles: boolean) => {
      const req = pendingRewind;
      if (!req || rewinding || !availability.canRewind) return;
      const effectiveRevertFiles = availability.canRevertFiles ? Boolean(revertFiles) : false;
      const action: RewindAction =
        availability.canStageRewind && req.kind === "undo" ? "stage" : "apply";
      const targetId = req.kind === "undo" ? req.targetTranscriptId : req.transcriptItemId;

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

        storeSetQueuedMessages(sessionKey, []);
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
                ? `已回退对话状态（移除 ${outcome.deleted_transcript_count} 条记录）`
                : t("runtimeV3.rewind.confirm"))
          );
          await refreshRuntimeV3State(true);
          await onReloadSession();
          return;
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
    onBeforeRewind?.();
    setStagedRewindBusy(true);
    try {
      const outcome = await hostApi.rewindOrchestratorTurnV3(
        flowId,
        staged.target_transcript_id,
        staged.revert_files,
        "commit"
      );
      storeSetQueuedMessages(sessionKey, []);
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

  const submitSideQuestion = useCallback(
    async (question: string, history: SideQuestionTurn[]): Promise<SideQuestionOutcome> =>
      hostApi.askSideQuestion(flowId, question, history),
    [hostApi, flowId]
  );

  return {
    activeCapabilities,
    availability,
    checkpointGateMap,
    compacting,
    togglingAutoCompaction,
    rewindModalOpen: pendingRewind !== null,
    rewinding,
    stagedRewindBusy,
    sideQuestionOpen,
    sideQuestionInitial,
    refreshRuntimeV3State,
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
    submitSideQuestion,
  };
}

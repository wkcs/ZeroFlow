/**
 * 会话模型选项偏好记忆、热切落盘、活会话实时命令合并与斜杠执行优先级共享 Hook。
 *
 * 同时供 `PlainChatView` 与 `FlowDetailView` 复用，避免重复实现并控制单文件行数。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { api } from "../../api";
import { useI18n, type MessageKey } from "../../i18n";
import { zhHans } from "../../i18n/messages/zh-Hans";
import { toast } from "../ui";
import {
  extractSlashCommandName,
  isBuiltinSlashCommand,
  type SlashFlowScope,
} from "./composerSlashSearch";
import type { QueuedFollowupItem, SlashCommandDef } from "./chatTypes";
import {
  getFlowSessionSnapshot,
  setFlowRuntimeOptionsState,
  useLiveRuntimeCommands,
} from "./flowSessionStore";
import {
  canonicalModelMemoryKey,
  stripSyntheticExtraOptions,
} from "../../utils/modelCatalogFold";
import {
  isProviderDeclaredSlashCommand,
  mergeLiveAndProbedCommands,
} from "../../utils/runtimeAuthView";
import type {
  ExecutePluginCommandResult,
  HostId,
  IndexedCommand,
  ModelOptionPreferenceRecord,
  RuntimeCapability,
  SlashCommandDescriptor,
  UpdateFlowRuntimeOptionsInput,
} from "../../types";

type HostApiClient = ReturnType<typeof api.forHost>;

/** 斜杠分发执行所需的最小宿主 API 子集，便于纯函数单测直接注入。 */
export interface SlashCommandHostApi {
  compactOrchestratorSession: (flowId: string, instructions?: string | null) => Promise<void>;
  executePluginCommand: (input: {
    command: string;
    args: string;
    flow_id: string;
    workspace_id: string;
  }) => Promise<ExecutePluginCommandResult>;
}

type SlashTranslateFn = (key: MessageKey, params?: Record<string, string | number>) => string;

function defaultSlashTranslate(
  key: MessageKey,
  params?: Record<string, string | number>
): string {
  const template = zhHans[key] ?? key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (_, k: string) =>
    params[k] !== undefined ? String(params[k]) : `{${k}}`
  );
}

export interface ExecuteSlashCommandParams {
  cmd: SlashCommandDef;
  args: string;
  flowId: string;
  workspaceId: string;
  flowScope: SlashFlowScope;
  capabilities?: Partial<RuntimeCapability> | null;
  hasNativeSession?: boolean;
  hasTurnDiffs?: boolean;
  mergedProviderCommands: SlashCommandDescriptor[];
  pluginCommands: IndexedCommand[];
  hostApi: SlashCommandHostApi;
  onPluginCommandResult: (res: ExecutePluginCommandResult) => void;
  onOpenArtifacts?: () => void;
  onOpenSideQuestion?: (initialQuestion?: string) => void;
  onOpenTurnDiff?: () => void;
  onCompactSession?: (instructions?: string | null) => Promise<boolean | void> | boolean | void;
  onBeforeExecutePlugin?: () => boolean;
  t?: SlashTranslateFn;
  notifyOk: (message: string) => void;
  notifyWarn: (message: string) => void;
  notifyErr: (message: string) => void;
  notifyInfo: (message: string) => void;
}

/**
 * 能力门控斜杠命令分发器（同时服务 Workflow 与 PlainChat）：
 * 1. 抢先拦截 `/compact`、`/btw`、`/diff` 并按运行时真实能力位强校验，绝不将不支持的指令降级为普通文本 prompt；
 * 2. 其余命令维持严格优先级：作用域内 builtin → provider / mcp_prompt / skill（直透后端）→ pluginCommands。
 */
export async function executeSlashCommandWithPriority(
  params: ExecuteSlashCommandParams
): Promise<boolean> {
  const {
    cmd,
    args,
    flowId,
    workspaceId,
    flowScope,
    capabilities,
    hasNativeSession,
    hasTurnDiffs,
    mergedProviderCommands,
    pluginCommands,
    hostApi,
    onPluginCommandResult,
    onOpenArtifacts,
    onOpenSideQuestion,
    onOpenTurnDiff,
    onCompactSession,
    onBeforeExecutePlugin,
    t,
    notifyOk,
    notifyWarn,
    notifyErr,
    notifyInfo,
  } = params;

  const translate = t ?? defaultSlashTranslate;
  const normalized = cmd.command.trim().toLowerCase();
  const hasExplicitCaps = capabilities !== undefined && capabilities !== null;

  if (onBeforeExecutePlugin && !onBeforeExecutePlugin()) {
    // 防止在会话尚未就绪时把原生控制命令误当作普通 prompt 发出
    if (normalized === "/compact" || normalized === "/btw" || normalized === "/diff") {
      notifyWarn(translate("runtimeV3.slash.sessionNotReady"));
      return true;
    }
    return false;
  }

  // 1. `/compact [instructions]`：一律走原生压缩 RPC 或外部回调，绝不降级成普通文本 prompt
  if (normalized === "/compact") {
    if (hasExplicitCaps && !capabilities.supports_compact) {
      notifyWarn(translate("runtimeV3.slash.compactUnsupported"));
      return true;
    }
    const cleanInstructions = args.trim();
    if (cleanInstructions && hasExplicitCaps && !capabilities.supports_compact_instructions) {
      notifyWarn(translate("runtimeV3.slash.compactInstructionsUnsupported"));
      return true;
    }
    try {
      if (onCompactSession) {
        await onCompactSession(cleanInstructions || null);
      } else if (flowId.trim()) {
        await hostApi.compactOrchestratorSession(flowId, cleanInstructions || null);
        notifyOk(translate("runtimeV3.compaction.completed"));
      } else {
        notifyWarn(translate("runtimeV3.slash.compactSessionNotReady"));
      }
    } catch (e) {
      notifyErr(e instanceof Error ? e.message : String(e));
    }
    return true;
  }

  // 2. `/btw [question]`：严格拦截并拉起独立支线问答浮层，绝不污染主会话
  if (normalized === "/btw") {
    const sideMode = capabilities?.side_question;
    if (hasExplicitCaps && (!sideMode || sideMode === "none")) {
      notifyWarn(translate("runtimeV3.slash.sideQuestionUnsupported"));
      return true;
    }
    if (hasNativeSession === false) {
      notifyWarn(translate("runtimeV3.slash.sideQuestionNoSession"));
      return true;
    }
    const question = args.trim();
    if (onOpenSideQuestion) {
      onOpenSideQuestion(question || undefined);
    } else {
      notifyInfo(translate("runtimeV3.slash.sideQuestionNotReady"));
    }
    return true;
  }

  // 3. `/diff`：Workflow 与 PlainChat 一致按能力门控打开原生轮次 Diff 视图
  if (normalized === "/diff") {
    if (hasExplicitCaps) {
      const allowDiff = Boolean(capabilities.supports_turn_diff) || Boolean(hasTurnDiffs);
      if (!allowDiff) {
        notifyWarn(translate("runtimeV3.slash.turnDiffUnsupported"));
        return true;
      }
      if (onOpenTurnDiff) {
        onOpenTurnDiff();
      } else if (flowScope === "workflow" && onOpenArtifacts) {
        onOpenArtifacts();
      } else {
        notifyInfo(translate("runtimeV3.slash.turnDiffNotReady"));
      }
      return true;
    }
    // 能力尚未传入/未就绪时：已有历史 turnDiffs 直接放行，否则走兼容回退，不把未知能力误判为不支持
    if (hasTurnDiffs === true) {
      if (onOpenTurnDiff) {
        onOpenTurnDiff();
      } else if (flowScope === "workflow" && onOpenArtifacts) {
        onOpenArtifacts();
      } else {
        notifyInfo(translate("runtimeV3.slash.turnDiffNotReady"));
      }
      return true;
    }
    if (onOpenTurnDiff) {
      onOpenTurnDiff();
      return true;
    }
    if (flowScope === "workflow" && onOpenArtifacts) {
      onOpenArtifacts();
      return true;
    }
  }

  if (isBuiltinSlashCommand(normalized, flowScope)) {
    return false;
  }
  if (isProviderDeclaredSlashCommand(normalized, mergedProviderCommands)) {
    return false;
  }
  const matched = pluginCommands.find(
    (item) => item.command.trim().toLowerCase() === normalized
  );
  if (!matched) {
    return false;
  }
  try {
    const res = await hostApi.executePluginCommand({
      command: matched.command,
      args,
      flow_id: flowId,
      workspace_id: workspaceId,
    });
    const out = res.output ?? "";
    if (out.length > 80 || out.includes("\n")) {
      onPluginCommandResult(res);
    } else if (out.trim()) {
      notifyOk(translate("runtimeV3.slash.pluginOutput", { command: res.command, output: out.trim() }));
    } else {
      notifyOk(translate("runtimeV3.slash.pluginExecuted", { command: res.command }));
    }
  } catch (e) {
    notifyErr(translate("runtimeV3.slash.pluginFailed", { error: String(e) }));
  }
  return true;
}

interface UseFlowModelAndSlashParams {
  hostId: HostId;
  hostApi: HostApiClient;
  workspaceId: string;
  flowId: string;
  sessionKey: string;
  runtimeChoice: string;
  modelChoice?: string;
  flowScope: SlashFlowScope;
  probedCommands: SlashCommandDescriptor[];
  pluginCommands: IndexedCommand[];
  isBusy: boolean;
  /** Phase 3A：活跃运行时能力声明，用于 `/compact`、`/btw`、`/diff` 强校验拦截 */
  capabilities?: Partial<RuntimeCapability> | null;
  /** Phase 3A：当前会话是否具备原生厂商会话（默认读取 `flowSessionStore`） */
  hasNativeSession?: boolean;
  /** Phase 3A：当前会话是否已有运行时原生轮次 Diff（默认读取 `flowSessionStore`） */
  hasTurnDiffs?: boolean;
  onPluginCommandResult: (res: ExecutePluginCommandResult) => void;
  onOpenArtifacts?: () => void;
  /** Phase 3A：`/btw [question]` 打开支线问答浮层并自动带入问题 */
  onOpenSideQuestion?: (initialQuestion?: string) => void;
  /** Phase 3A：`/diff` 打开原生轮次 Diff 视图（Workflow 与 PlainChat 通用） */
  onOpenTurnDiff?: () => void;
  /** Phase 3A：可选外部接管 `/compact [instructions]` 执行 */
  onCompactSession?: (instructions?: string | null) => Promise<boolean | void> | boolean | void;
  onBeforeExecutePlugin?: () => boolean;
}

export function useFlowModelAndSlash({
  hostId,
  hostApi,
  workspaceId,
  flowId,
  sessionKey,
  runtimeChoice,
  modelChoice = "",
  flowScope,
  probedCommands,
  pluginCommands,
  isBusy,
  capabilities,
  hasNativeSession,
  hasTurnDiffs,
  onPluginCommandResult,
  onOpenArtifacts,
  onOpenSideQuestion,
  onOpenTurnDiff,
  onCompactSession,
  onBeforeExecutePlugin,
}: UseFlowModelAndSlashParams) {
  const { t } = useI18n();
  const [modelOptionPreferences, setModelOptionPreferences] = useState<
    ModelOptionPreferenceRecord[]
  >([]);
  const commitSeqRef = useRef(0);

  // 订阅活会话实时斜杠命令流，并与初始静态探测结果合并去重
  const liveRuntimeCommands = useLiveRuntimeCommands(hostId, workspaceId, runtimeChoice);
  const mergedProviderCommands = useMemo(
    () => mergeLiveAndProbedCommands(probedCommands, liveRuntimeCommands),
    [probedCommands, liveRuntimeCommands]
  );

  // 拉取并缓存当前主机上的模型选项偏好记忆（切换主机或重新挂载时刷新）
  useEffect(() => {
    let cancelled = false;
    void hostApi
      .listModelOptionPreferences()
      .then((list) => {
        if (!cancelled && Array.isArray(list)) {
          setModelOptionPreferences(list);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [hostApi, hostId]);

  // 切换模型/思考等级/动态选项时立即落盘与热切，并同步更新内存偏好记忆与会话快照
  const handleCommitRuntimeOptions = useCallback(
    async (patch: Partial<UpdateFlowRuntimeOptionsInput>) => {
      if (!flowId) return;
      const seq = ++commitSeqRef.current;
      const sanitizedExtra = patch.extra_options
        ? stripSyntheticExtraOptions(patch.extra_options)
        : undefined;
      const runtimeChanged = Boolean(
        patch.runtime_id !== undefined && patch.runtime_id !== runtimeChoice
      );
      const nextMemKey = patch.model_id ? canonicalModelMemoryKey(patch.model_id) : null;
      const curMemKey = modelChoice ? canonicalModelMemoryKey(modelChoice) : null;
      const modelChanged = Boolean(
        patch.model_id !== undefined &&
          patch.model_id !== modelChoice &&
          (nextMemKey !== curMemKey || nextMemKey === null)
      );
      // 跨运行时或跨模型族切换时先清空旧会话动态选项，杜绝旧选项串入新模型
      if (runtimeChanged || modelChanged) {
        setFlowRuntimeOptionsState(sessionKey, {
          dynamicOptions: [],
          dynamicOptionsRuntimeId: null,
        });
      }
      try {
        const res = await hostApi.updateFlowRuntimeOptions({
          ...patch,
          flow_id: flowId,
          workspace_id: workspaceId,
          extra_options: sanitizedExtra,
        });
        if (seq !== commitSeqRef.current) return;
        const resolvedRtId = patch.runtime_id?.trim() || runtimeChoice || null;
        setFlowRuntimeOptionsState(sessionKey, {
          permissionMode: res.permission_mode,
          interactionMode: res.interaction_mode === "plan" ? "plan" : "default",
          extraOptions: res.extra_options ?? {},
          dynamicOptions:
            runtimeChanged || modelChanged ? (res.options ?? []) : res.options,
          dynamicOptionsRuntimeId:
            res.options !== undefined
              ? res.options.length > 0
                ? resolvedRtId
                : null
              : runtimeChanged || modelChanged
                ? null
                : undefined,
          pendingRestartNotice:
            res.outcome === "requires_restart" && isBusy ? "requires_restart" : null,
        });

        // 同步本地偏好记忆缓存，便于浮层内连续切换模型时立即可回显
        const rtId = patch.runtime_id?.trim() || runtimeChoice;
        const memKey = patch.model_id ? canonicalModelMemoryKey(patch.model_id) : null;
        if (rtId && memKey) {
          const updatedPref: ModelOptionPreferenceRecord = {
            runtime_id: rtId,
            canonical_model_id: memKey,
            reasoning_effort: res.reasoning_effort ?? null,
            extra_options: { ...(res.extra_options ?? {}) },
            updated_at: new Date().toISOString(),
          };
          setModelOptionPreferences((prev) => {
            const idx = prev.findIndex(
              (p) => p.runtime_id === rtId && p.canonical_model_id === memKey
            );
            if (idx >= 0) {
              const next = [...prev];
              next[idx] = updatedPref;
              return next;
            }
            return [...prev, updatedPref];
          });
        }
      } catch (err) {
        if (seq === commitSeqRef.current) {
          toast.warn(err instanceof Error ? err.message : String(err));
        }
      }
    },
    [hostApi, flowId, workspaceId, sessionKey, isBusy, runtimeChoice, modelChoice]
  );

  // 严格执行优先级：Phase 3A 原生能力拦截（/compact /btw /diff）→ builtin → provider → pluginCommands
  const executeSlashWithPriority = useCallback(
    async (cmd: SlashCommandDef, args: string): Promise<boolean> => {
      const snap = sessionKey ? getFlowSessionSnapshot(sessionKey) : null;
      return executeSlashCommandWithPriority({
        cmd,
        args,
        flowId,
        workspaceId,
        flowScope,
        capabilities,
        hasNativeSession:
          hasNativeSession !== undefined ? hasNativeSession : snap?.hasNativeSession,
        hasTurnDiffs:
          hasTurnDiffs !== undefined
            ? hasTurnDiffs
            : snap
              ? snap.turnDiffs.length > 0
              : undefined,
        mergedProviderCommands,
        pluginCommands,
        hostApi,
        onPluginCommandResult,
        onOpenArtifacts,
        onOpenSideQuestion,
        onOpenTurnDiff,
        onCompactSession,
        onBeforeExecutePlugin,
        t,
        notifyOk: toast.ok,
        notifyWarn: toast.warn,
        notifyErr: toast.err,
        notifyInfo: toast.info,
      });
    },
    [
      capabilities,
      flowId,
      flowScope,
      hasNativeSession,
      hasTurnDiffs,
      hostApi,
      mergedProviderCommands,
      onBeforeExecutePlugin,
      onCompactSession,
      onOpenArtifacts,
      onOpenSideQuestion,
      onOpenTurnDiff,
      onPluginCommandResult,
      pluginCommands,
      sessionKey,
      t,
      workspaceId,
    ]
  );

  // 排队 `/` 命令严禁中途 Steer 插入运行中会话（无论是否携带附件，与后端 guard_steer_slash_command 严格对齐）
  const guardPromoteQueuedToSteer = useCallback(
    (item: QueuedFollowupItem): boolean => {
      if (extractSlashCommandName(item.text) !== null) {
        toast.warn(t("slash.queuedInsertBlocked"));
        return false;
      }
      return true;
    },
    [t]
  );

  return {
    modelOptionPreferences,
    mergedProviderCommands,
    handleCommitRuntimeOptions,
    executeSlashWithPriority,
    guardPromoteQueuedToSteer,
  };
}

/**
 * 会话模型选项偏好记忆、热切落盘、活会话实时命令合并与斜杠执行优先级共享 Hook。
 *
 * 同时供 `PlainChatView` 与 `FlowDetailView` 复用，避免重复实现并控制单文件行数。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { api } from "../../api";
import { useI18n } from "../../i18n";
import { toast } from "../ui";
import {
  extractSlashCommandName,
  isBuiltinSlashCommand,
  type SlashFlowScope,
} from "./composerSlashSearch";
import type { QueuedFollowupItem, SlashCommandDef } from "./chatTypes";
import { setFlowRuntimeOptionsState, useLiveRuntimeCommands } from "./flowSessionStore";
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
  SlashCommandDescriptor,
  UpdateFlowRuntimeOptionsInput,
} from "../../types";

type HostApiClient = ReturnType<typeof api.forHost>;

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
  onPluginCommandResult: (res: ExecutePluginCommandResult) => void;
  onOpenArtifacts?: () => void;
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
  onPluginCommandResult,
  onOpenArtifacts,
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

  // 严格执行优先级：作用域内 builtin → provider / mcp_prompt / skill（直透后端）→ pluginCommands
  const executeSlashWithPriority = useCallback(
    async (cmd: SlashCommandDef, args: string): Promise<boolean> => {
      if (onBeforeExecutePlugin && !onBeforeExecutePlugin()) {
        return false;
      }
      const normalized = cmd.command.trim().toLowerCase();
      if (flowScope === "workflow" && normalized === "/diff" && onOpenArtifacts) {
        onOpenArtifacts();
        return true;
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
          toast.ok(`${res.command}：${out.trim()}`);
        } else {
          toast.ok(`已执行插件命令 ${res.command}`);
        }
      } catch (e) {
        toast.err(`执行插件命令失败：${String(e)}`);
      }
      return true;
    },
    [
      flowScope,
      flowId,
      hostApi,
      mergedProviderCommands,
      onBeforeExecutePlugin,
      onOpenArtifacts,
      onPluginCommandResult,
      pluginCommands,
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

/**
 * 多运行时适配 v3 Phase 3A 浏览器高仿真预览状态机与 RPC 模拟实现。
 *
 * 严格遵循「仅使用 Runtime 自身能力、绝不伪造」红线：
 * - 按 6 类运行时能力矩阵（Claude / Codex / Pi / Agy / Grok / DSH）动态门控全部 9 项原生操作；
 * - 模拟压缩流式进度事件（`compaction_status` + `context_usage`）、原生分叉（Workflow + PlainChat）、
 *   3 级回退（`none` 诚实报错、`history-only` 拒 `revertFiles=true`、`history-and-files` 支持文件恢复与两阶段暂存）、
 *   `/btw` 支线问答（零写入主会话）、原生轮次 Diff 查询与队列策略切换。
 */

import type {
  ChatAttachmentPreview,
  ChatAttachmentUpload,
  CompactionStatusEvent,
  ContextUsageSnapshot,
  FileDiffEntry,
  FlowRecord,
  FlowRuntimeV3State,
  QueueDeliveryMode,
  RewindAction,
  RewindOrchestratorOutcome,
  RuntimeCapability,
  RuntimeInfo,
  SideQuestionOutcome,
  SideQuestionTurn,
  StagedRewindState,
  StoredNativeCheckpoint,
  TranscriptItemRecord,
  TurnDiffRecord,
  WorkspaceRecord,
} from "../types";
import { resolveMockChatRuntimeId, V3_DEMO_PLAIN_FLOW_ID } from "./mockRuntimeV3Fixtures";

export interface MockRuntimeV3StateStore {
  flows: FlowRecord[];
  workspaces: WorkspaceRecord[];
  transcripts: TranscriptItemRecord[];
  runtimes: RuntimeInfo[];
}

interface FlowV3MutableState {
  vendorSessionId: string;
  contextUsage: ContextUsageSnapshot | null;
  autoCompactionEnabled: boolean | null;
  steeringMode: QueueDeliveryMode | null;
  followupMode: QueueDeliveryMode | null;
  stagedRewind: StagedRewindState | null;
  turnDiffs: TurnDiffRecord[];
  nativeFollowupQueue: Array<{ message: string; attachmentsCount: number; enqueuedAt: string }>;
}

const DEFAULT_CLAUDE_BREAKDOWN = JSON.stringify({
  system_prompt: 11200,
  tools: 16400,
  messages: 68400,
  memory: 4800,
});

const CODEX_SAMPLE_FILES: FileDiffEntry[] = [
  {
    path: "crates/zf-orchestrator/src/orchestrator_native_ops.rs",
    old_path: null,
    status: "modified",
    unified_diff:
      "@@ -1198,6 +1198,10 @@ impl OrchestratorService {\n         let rt_id = ctx.runtime_id.as_str();\n+        if ctx.capabilities.rewind == RewindSupport::None {\n+            return Err(OrchestratorError::Runtime(\"不支持原生会话回退\".into()));\n+        }\n         match ctx.capabilities.rewind {",
    additions: 4,
    deletions: 0,
  },
  {
    path: "apps/desktop/src/types/runtimeV3.ts",
    old_path: null,
    status: "added",
    unified_diff:
      "@@ -0,0 +1,5 @@\n+export type RewindSupport = \"none\" | \"history-only\" | \"history-and-files\";\n+export type SideQuestionMode = \"none\" | \"native\" | \"ephemeral-fork\";\n+export type RewindAction = \"apply\" | \"stage\" | \"unrevert\" | \"commit\";\n+export type QueueDeliveryMode = \"one-at-a-time\" | \"all\";\n+export type CompactionPhase = \"started\" | \"delta\" | \"completed\" | \"failed\";",
    additions: 5,
    deletions: 0,
  },
];

const GROK_SAMPLE_FILES: FileDiffEntry[] = [
  {
    path: "apps/desktop/src/components/chat/TurnDiffSheet.tsx",
    old_path: null,
    status: "added",
    unified_diff:
      "@@ -0,0 +1,3 @@\n+export function TurnDiffSheet() {\n+  return null;\n+}",
    additions: 3,
    deletions: 0,
  },
];

function nowIso(): string {
  return new Date().toISOString();
}

function buildInitialContextUsage(runtimeId: string): ContextUsageSnapshot | null {
  const now = nowIso();
  switch (runtimeId) {
    case "claude-code":
      return {
        used_tokens: 100_800,
        context_window: 200_000,
        auto_compact_window: 165_000,
        cache_read_tokens: 64_200,
        cache_write_tokens: 12_400,
        breakdown_json: DEFAULT_CLAUDE_BREAKDOWN,
        updated_at: now,
      };
    case "codex":
      return {
        used_tokens: 74_500,
        context_window: 400_000,
        auto_compact_window: null,
        cache_read_tokens: 41_000,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: now,
      };
    case "pi":
      return {
        used_tokens: 118_400,
        context_window: 1_048_576,
        auto_compact_window: null,
        cache_read_tokens: 32_000,
        cache_write_tokens: 4_800,
        breakdown_json: null,
        updated_at: now,
      };
    case "agy":
      return {
        used_tokens: 86_200,
        context_window: 1_048_576,
        auto_compact_window: null,
        cache_read_tokens: 24_600,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: now,
      };
    case "grok-build":
      return {
        used_tokens: 61_500,
        context_window: 500_000,
        auto_compact_window: null,
        cache_read_tokens: 18_200,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: now,
      };
    case "dsh":
      return null;
    default:
      return {
        used_tokens: 48_000,
        context_window: 200_000,
        auto_compact_window: null,
        cache_read_tokens: 12_000,
        cache_write_tokens: 0,
        breakdown_json: null,
        updated_at: now,
      };
  }
}

function buildInitialTurnDiffs(flowId: string, runtimeId: string): TurnDiffRecord[] {
  const now = nowIso();
  if (runtimeId === "codex") {
    return [
      {
        flow_id: flowId,
        scope_key: "_orchestrator",
        turn_id: "codex-turn-1",
        runtime_id: "codex",
        unified_diff: CODEX_SAMPLE_FILES.map((f) => `--- a/${f.path}\n+++ b/${f.path}\n${f.unified_diff}`).join("\n"),
        files: CODEX_SAMPLE_FILES.map((f) => ({ ...f })),
        files_json: JSON.stringify(CODEX_SAMPLE_FILES),
        is_cumulative: false,
        updated_at: now,
      },
    ];
  }
  if (runtimeId === "grok-build") {
    return [
      {
        flow_id: flowId,
        scope_key: "_orchestrator",
        turn_id: "grok-turn-1",
        runtime_id: "grok-build",
        unified_diff: GROK_SAMPLE_FILES.map((f) => `--- /dev/null\n+++ b/${f.path}\n${f.unified_diff}`).join("\n"),
        files: GROK_SAMPLE_FILES.map((f) => ({ ...f })),
        files_json: JSON.stringify(GROK_SAMPLE_FILES),
        is_cumulative: false,
        updated_at: now,
      },
    ];
  }
  return [];
}

function isRuntimeSwitchItem(item: TranscriptItemRecord): boolean {
  if (!item.metadata_json || item.metadata_json === "{}") return false;
  try {
    const meta = JSON.parse(item.metadata_json) as { runtime_switch?: unknown };
    return meta.runtime_switch !== null && meta.runtime_switch !== undefined;
  } catch {
    return false;
  }
}

function isSessionBoundaryItem(item: TranscriptItemRecord): boolean {
  if (!item.metadata_json || item.metadata_json === "{}") return false;
  try {
    const meta = JSON.parse(item.metadata_json) as { session_boundary?: unknown };
    return Boolean(meta.session_boundary);
  } catch {
    return false;
  }
}

function extractCheckpointFromItem(item: TranscriptItemRecord): StoredNativeCheckpoint | null {
  if (!item.metadata_json || item.metadata_json === "{}") return null;
  try {
    const meta = JSON.parse(item.metadata_json) as {
      native_checkpoint?: StoredNativeCheckpoint | null;
    };
    return meta.native_checkpoint ?? null;
  } catch {
    return null;
  }
}

function resolveFlowActiveRuntime(
  state: MockRuntimeV3StateStore,
  flowId: string
): { flow: FlowRecord | undefined; runtimeId: string; runtime: RuntimeInfo | undefined; caps: RuntimeCapability | undefined } {
  const flow = state.flows.find((f) => f.flow_id === flowId);
  const runtimeId = resolveMockChatRuntimeId(flow, state.transcripts);
  const runtime = state.runtimes.find((r) => r.id === runtimeId);
  return { flow, runtimeId, runtime, caps: runtime?.capabilities };
}

/** 构造浏览器高仿真预览态 Phase 3A 全量 9 项原生会话操作方法集合（薄接入 `mockBackend.ts`）。 */
export function createMockRuntimeV3Ops(
  state: MockRuntimeV3StateStore,
  attachmentStore: Map<string, ChatAttachmentPreview>,
  emitEvent: (event: string, payload: unknown) => void
) {
  const flowStates = new Map<string, FlowV3MutableState>();

  function getOrInitFlowState(flowId: string): {
    entry: FlowV3MutableState;
    flow: FlowRecord | undefined;
    runtimeId: string;
    caps: RuntimeCapability | undefined;
  } {
    const { flow, runtimeId, caps } = resolveFlowActiveRuntime(state, flowId);
    let entry = flowStates.get(flowId);
    if (!entry) {
      const existingSid =
        flow?.orchestrator_session_id?.trim() ||
        (flowId === V3_DEMO_PLAIN_FLOW_ID ? "claude-v3-demo-sess" : `mock-${runtimeId}-${flowId}`);
      entry = {
        vendorSessionId: existingSid,
        contextUsage: caps?.supports_context_usage ? buildInitialContextUsage(runtimeId) : null,
        autoCompactionEnabled: caps?.supports_auto_compaction_toggle ? true : null,
        steeringMode: caps?.supports_queue_mode ? "one-at-a-time" : null,
        followupMode: caps?.supports_queue_mode ? "one-at-a-time" : null,
        stagedRewind: null,
        turnDiffs: caps?.supports_turn_diff ? buildInitialTurnDiffs(flowId, runtimeId) : [],
        nativeFollowupQueue: [],
      };
      flowStates.set(flowId, entry);
    }
    return { entry, flow, runtimeId, caps };
  }

  function buildCheckpointsForFlow(
    flowId: string,
    runtimeId: string,
    caps: RuntimeCapability | undefined
  ): {
    ids: Record<string, string>;
    records: Record<string, StoredNativeCheckpoint>;
  } {
    const ids: Record<string, string> = {};
    const records: Record<string, StoredNativeCheckpoint> = {};
    const canCheckpoint =
      Boolean(caps?.supports_fork) || (caps?.rewind !== undefined && caps.rewind !== "none");
    if (!canCheckpoint) return { ids, records };

    const items = state.transcripts
      .filter((t) => t.flow_id === flowId && t.channel === "orchestrator")
      .sort((a, b) => a.id - b.id);
    let latestBoundary = -1;
    for (const item of items) {
      if (isSessionBoundaryItem(item)) latestBoundary = item.id;
    }

    for (const item of items) {
      if (item.id <= latestBoundary) continue;
      if (isRuntimeSwitchItem(item) || isSessionBoundaryItem(item)) continue;
      if (item.role !== "human" && item.role !== "assistant") continue;
      const explicit = extractCheckpointFromItem(item);
      const cp: StoredNativeCheckpoint = explicit ?? {
        runtime_id: runtimeId,
        checkpoint_id: `${runtimeId}-cp-${item.id}`,
        turn_id: `turn-${item.id}`,
        user_message_id: item.role === "human" ? `msg-${item.id}` : null,
        includes_files: caps?.rewind === "history-and-files",
      };
      ids[String(item.id)] = cp.checkpoint_id;
      records[String(item.id)] = cp;
    }
    return { ids, records };
  }

  const getFlowRuntimeV3State = async (flowId: string): Promise<FlowRuntimeV3State> => {
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    const { ids, records } = buildCheckpointsForFlow(flowId, runtimeId, caps);
    return {
      flow_id: flowId,
      active_runtime_id: runtimeId,
      vendor_session_id: entry.vendorSessionId,
      has_native_session: Boolean(entry.vendorSessionId),
      context_usage: caps?.supports_context_usage && entry.contextUsage ? { ...entry.contextUsage } : null,
      auto_compaction_enabled: caps?.supports_auto_compaction_toggle
        ? entry.autoCompactionEnabled
        : null,
      queue_modes: {
        steering_mode: caps?.supports_queue_mode ? entry.steeringMode : null,
        followup_mode: caps?.supports_queue_mode ? entry.followupMode : null,
      },
      staged_rewind: entry.stagedRewind ? { ...entry.stagedRewind } : null,
      checkpoint_ids_by_transcript: ids,
      checkpoints_by_transcript: records,
    };
  };

  const compactOrchestratorSession = async (
    flowId: string,
    instructions?: string | null
  ): Promise<void> => {
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    if (!caps?.supports_compact) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生上下文压缩`);
    }
    const cleanInst = instructions?.trim() || "";
    if (cleanInst && !caps.supports_compact_instructions) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持附带自定义指令的上下文压缩`);
    }
    const preTokens = entry.contextUsage?.used_tokens ?? 96_000;
    const postTokens = Math.max(12_000, Math.round(preTokens * 0.32));
    const startedEvent: CompactionStatusEvent = {
      phase: "started",
      summary: cleanInst ? `聚焦压缩：${cleanInst}` : null,
      error: null,
      pre_tokens: preTokens,
      post_tokens: null,
      updated_at: nowIso(),
    };
    emitEvent("zeroflow://agent-delta", {
      flow_id: flowId,
      channel: "orchestrator",
      node_key: "_orchestrator",
      role: "compaction_status",
      runtime_id: runtimeId,
      model_id: null,
      call_id: null,
      tool_name: null,
      tool_input: null,
      is_error: false,
      content: JSON.stringify(startedEvent),
      subagent_id: null,
    });

    if (entry.contextUsage) {
      entry.contextUsage = {
        ...entry.contextUsage,
        used_tokens: postTokens,
        cache_read_tokens: Math.round(postTokens * 0.55),
        updated_at: nowIso(),
      };
      emitEvent("zeroflow://agent-delta", {
        flow_id: flowId,
        channel: "orchestrator",
        node_key: "_orchestrator",
        role: "context_usage",
        runtime_id: runtimeId,
        model_id: null,
        call_id: null,
        tool_name: null,
        tool_input: null,
        is_error: null,
        content: JSON.stringify(entry.contextUsage),
        subagent_id: null,
      });
    }

    const completedEvent: CompactionStatusEvent = {
      phase: "completed",
      summary: cleanInst
        ? `已按「${cleanInst}」压缩上下文`
        : "已完成原生会话上下文压缩",
      error: null,
      pre_tokens: preTokens,
      post_tokens: postTokens,
      updated_at: nowIso(),
    };
    emitEvent("zeroflow://agent-delta", {
      flow_id: flowId,
      channel: "orchestrator",
      node_key: "_orchestrator",
      role: "compaction_status",
      runtime_id: runtimeId,
      model_id: null,
      call_id: null,
      tool_name: null,
      tool_input: null,
      is_error: false,
      content: JSON.stringify(completedEvent),
      subagent_id: null,
    });
    emitEvent("zeroflow://flow-updated", flowId);
  };

  const setOrchestratorAutoCompaction = async (
    flowId: string,
    enabled: boolean
  ): Promise<void> => {
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    if (!caps?.supports_auto_compaction_toggle) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生自动上下文压缩开关`);
    }
    entry.autoCompactionEnabled = enabled;
    emitEvent("zeroflow://flow-updated", flowId);
  };

  const rewindOrchestratorTurnV3 = async (
    flowId: string,
    targetTranscriptId: number,
    revertFiles = false,
    action: RewindAction = "apply"
  ): Promise<RewindOrchestratorOutcome> => {
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    const rewindCap = caps?.rewind ?? "none";

    if (rewindCap === "none") {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生会话回退（rewind=none），拒绝降级删除本地历史`);
    }
    if (rewindCap === "history-only") {
      if (revertFiles) {
        throw new Error(`运行时 \`${runtimeId}\` 仅支持回退会话历史（history-only），不支持回滚磁盘文件`);
      }
      if (action !== "apply") {
        throw new Error(`运行时 \`${runtimeId}\` 不支持两阶段回退动作 \`${action}\``);
      }
    }
    if (rewindCap === "history-and-files" && action !== "apply" && !caps?.supports_staged_rewind) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持两阶段暂存回退动作 \`${action}\``);
    }

    if (action === "stage") {
      const staged: StagedRewindState = {
        target_transcript_id: targetTranscriptId,
        checkpoint_id: `${runtimeId}-cp-${targetTranscriptId}`,
        revert_files: revertFiles,
        staged_at: nowIso(),
      };
      entry.stagedRewind = staged;
      emitEvent("zeroflow://flow-updated", flowId);
      return {
        flow_id: flowId,
        action,
        target_transcript_id: targetTranscriptId,
        deleted_transcript_count: 0,
        deleted_turn_diff_count: 0,
        new_session_id: null,
        files_reverted: revertFiles,
        staged: true,
        reverted_files: revertFiles ? ["src/main.rs"] : [],
        summary: "已暂存原生回退",
        staged_rewind: { ...staged },
      };
    }

    if (action === "unrevert") {
      if (!entry.stagedRewind) {
        throw new Error("当前会话不存在已暂存的回退状态");
      }
      const tid = entry.stagedRewind.target_transcript_id;
      entry.stagedRewind = null;
      emitEvent("zeroflow://flow-updated", flowId);
      return {
        flow_id: flowId,
        action,
        target_transcript_id: tid,
        deleted_transcript_count: 0,
        deleted_turn_diff_count: 0,
        new_session_id: null,
        files_reverted: false,
        staged: false,
        reverted_files: [],
        summary: "已取消暂存回退并恢复文件",
        staged_rewind: null,
      };
    }

    const effectiveTargetId =
      action === "commit" ? (entry.stagedRewind?.target_transcript_id ?? targetTranscriptId) : targetTranscriptId;
    const effectiveRevertFiles =
      action === "commit" ? Boolean(entry.stagedRewind?.revert_files) : revertFiles;

    const prior = state.transcripts
      .filter((t) => t.flow_id === flowId && t.channel === "orchestrator" && t.id < effectiveTargetId)
      .sort((a, b) => a.id - b.id);
    let deleteFromId = effectiveTargetId;
    for (let i = prior.length - 1; i >= 0; i--) {
      if (!isRuntimeSwitchItem(prior[i])) break;
      deleteFromId = prior[i].id;
    }
    const beforeLen = state.transcripts.length;
    state.transcripts = state.transcripts.filter(
      (t) => !(t.flow_id === flowId && t.channel === "orchestrator" && t.id >= deleteFromId)
    );
    const deletedCount = beforeLen - state.transcripts.length;
    const deletedDiffs = entry.turnDiffs.length;
    entry.turnDiffs = [];
    entry.contextUsage = null;
    entry.stagedRewind = null;
    const newSessionId = `${entry.vendorSessionId}-rw-${Date.now().toString(36).slice(-4)}`;
    entry.vendorSessionId = newSessionId;
    emitEvent("zeroflow://flow-updated", flowId);

    return {
      flow_id: flowId,
      action,
      target_transcript_id: effectiveTargetId,
      deleted_transcript_count: deletedCount,
      deleted_turn_diff_count: deletedDiffs,
      new_session_id: newSessionId,
      files_reverted: effectiveRevertFiles && rewindCap === "history-and-files",
      staged: false,
      reverted_files:
        effectiveRevertFiles && rewindCap === "history-and-files"
          ? ["crates/zf-contracts/src/command_safety.rs"]
          : [],
      summary: effectiveRevertFiles ? "已回退对话历史并恢复磁盘文件" : "已回退原生会话历史",
      staged_rewind: null,
    };
  };

  const revertOrchestratorTurn = async (
    _ws: string,
    flowId: string,
    transcriptItemId: number
  ): Promise<number> => {
    const res = await rewindOrchestratorTurnV3(flowId, transcriptItemId, false, "apply");
    return res.deleted_transcript_count;
  };

  const forkOrchestratorTurn = async (
    ws: string,
    flowId: string,
    transcriptItemId: number,
    newTitle?: string | null
  ): Promise<FlowRecord> => {
    const { flow: src, runtimeId, caps } = getOrInitFlowState(flowId);
    if (!src) throw new Error(`工作流 ${flowId} 不存在`);
    if (!caps?.supports_fork) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生会话分叉（supports_fork=false）`);
    }
    const now = nowIso();
    const newFlowId = `${now.slice(0, 10).replace(/-/g, "")}-br-${Math.random()
      .toString(36)
      .slice(2, 6)}`;
    let inputs: Record<string, unknown> = {};
    try {
      const parsed = JSON.parse(src.inputs_json);
      if (parsed && typeof parsed === "object") inputs = { ...parsed };
    } catch {
      inputs = {};
    }
    inputs.forked_from_flow_id = flowId;
    inputs.forked_from_turn_id = transcriptItemId;
    const explicitTitle = newTitle?.trim() || "";
    const resolvedTitle =
      explicitTitle ||
      (src.session_title?.trim()
        ? src.session_title.trim().endsWith("(分支)")
          ? src.session_title.trim()
          : `${src.session_title.trim()} (分支)`
        : `${src.workflow_name} (分支)`);

    let labeled = false;
    for (const k of ["user_request", "requirement", "bug_report"]) {
      const v = inputs[k];
      if (typeof v === "string" && v.trim()) {
        inputs[k] = explicitTitle || (v.trim().endsWith("(分支)") ? v.trim() : `${v.trim()} (分支)`);
        labeled = true;
        break;
      }
    }
    if (!labeled) {
      inputs.user_request = resolvedTitle;
    }

    const newVendorSid = `mock-fork-${runtimeId}-${newFlowId}`;
    const forked: FlowRecord = {
      ...src,
      flow_id: newFlowId,
      workspace_id: ws || src.workspace_id,
      status: "running",
      inputs_json: JSON.stringify(inputs),
      session_title: resolvedTitle,
      orchestrator_session_id: newVendorSid,
      created_at: now,
      updated_at: now,
    };
    state.flows.unshift(forked);

    const srcMsgs = state.transcripts.filter(
      (t) => t.flow_id === flowId && t.channel === "orchestrator" && t.id <= transcriptItemId
    );
    let nextId = state.transcripts.reduce((m, t) => Math.max(m, t.id), 0) + 1;
    for (const item of srcMsgs) {
      try {
        const meta = JSON.parse(item.metadata_json) as {
          attachments?: Array<{ relative_path?: string }>;
        };
        for (const att of meta.attachments ?? []) {
          if (att.relative_path) {
            const orig = attachmentStore.get(`${flowId}:${att.relative_path}`);
            if (orig) {
              attachmentStore.set(`${newFlowId}:${att.relative_path}`, { ...orig });
            }
          }
        }
      } catch {
        // 忽略无效元数据
      }
      state.transcripts.push({
        ...item,
        id: nextId++,
        flow_id: newFlowId,
      });
    }

    const srcV3 = flowStates.get(flowId);
    flowStates.set(newFlowId, {
      vendorSessionId: newVendorSid,
      contextUsage: srcV3?.contextUsage ? { ...srcV3.contextUsage } : buildInitialContextUsage(runtimeId),
      autoCompactionEnabled: srcV3?.autoCompactionEnabled ?? null,
      steeringMode: srcV3?.steeringMode ?? null,
      followupMode: srcV3?.followupMode ?? null,
      stagedRewind: null,
      turnDiffs: [],
      nativeFollowupQueue: [],
    });
    emitEvent("zeroflow://flow-updated", newFlowId);
    return { ...forked };
  };

  const askSideQuestion = async (
    flowId: string,
    question: string,
    history: SideQuestionTurn[] = []
  ): Promise<SideQuestionOutcome> => {
    const cleanQ = question.trim();
    if (!cleanQ) throw new Error("支线问题不能为空");
    const { runtimeId, caps } = getOrInitFlowState(flowId);
    const route = caps?.side_question ?? "none";
    if (route === "none") {
      throw new Error(`运行时 \`${runtimeId}\` 不支持 \`/btw\` 支线问答`);
    }
    const routeHint =
      route === "native"
        ? "经由原生支线控制协议直接回答"
        : "经由临时只读分叉（无工具调用、完成后已回收）回答";
    const histNote = history.length > 0 ? `（结合先前 ${history.length} 条支线追问）` : "";
    const activeRuntime = state.runtimes.find((r) => r.id === runtimeId);
    const defaultModel = activeRuntime?.models.find((m) => m.is_default)?.id ?? activeRuntime?.models[0]?.id ?? null;

    return {
      flow_id: flowId,
      runtime_id: runtimeId,
      route,
      answer: `${routeHint}${histNote}：针对「${cleanQ}」，当前主会话上下文未受影响，可直接继续主流程。`,
      model_id: defaultModel,
    };
  };

  const enqueueNativeFollowup = async (
    flowId: string,
    message: string,
    attachments: ChatAttachmentUpload[] = []
  ): Promise<void> => {
    if (!message.trim() && attachments.length === 0) {
      throw new Error("跟进消息内容与附件不能同时为空");
    }
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    if (!caps?.supports_native_followup_queue) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生跟进消息队列`);
    }
    entry.nativeFollowupQueue.push({
      message: message.trim(),
      attachmentsCount: attachments.length,
      enqueuedAt: nowIso(),
    });
  };

  const configureNativeQueue = async (
    flowId: string,
    steeringMode?: QueueDeliveryMode | null,
    followupMode?: QueueDeliveryMode | null,
    clear = false
  ): Promise<void> => {
    const { entry, runtimeId, caps } = getOrInitFlowState(flowId);
    if (!caps?.supports_queue_mode) {
      throw new Error(`运行时 \`${runtimeId}\` 不支持原生队列策略配置`);
    }
    if (steeringMode) entry.steeringMode = steeringMode;
    if (followupMode) entry.followupMode = followupMode;
    if (clear) entry.nativeFollowupQueue = [];
    emitEvent("zeroflow://flow-updated", flowId);
  };

  const getSessionTurnDiffs = async (flowId: string): Promise<TurnDiffRecord[]> => {
    const { entry } = getOrInitFlowState(flowId);
    return entry.turnDiffs.map((d) => ({
      ...d,
      files: d.files.map((f) => ({ ...f })),
    }));
  };

  return {
    getFlowRuntimeV3State,
    compactOrchestratorSession,
    setOrchestratorAutoCompaction,
    rewindOrchestratorTurnV3,
    revertOrchestratorTurn,
    forkOrchestratorTurn,
    askSideQuestion,
    enqueueNativeFollowup,
    configureNativeQueue,
    getSessionTurnDiffs,
  };
}

/** 处理浏览器预览态远端主机的 Phase 3A 原生 RPC（保持 `mockHostBackend.ts` 低于行数上限）。 */
export function handleMockRemoteRuntimeV3Rpc(
  hostName: string,
  defaultRuntimeId: string,
  method: string,
  params: Record<string, unknown>
): unknown | undefined {
  const flowId = String(params.flow_id ?? "");
  switch (method) {
    case "get_flow_runtime_v3_state":
      return {
        flow_id: flowId,
        active_runtime_id: defaultRuntimeId,
        vendor_session_id: `remote-${defaultRuntimeId}-${flowId}`,
        has_native_session: Boolean(flowId),
        context_usage: buildInitialContextUsage(defaultRuntimeId),
        auto_compaction_enabled: defaultRuntimeId === "pi" ? true : null,
        queue_modes: { steering_mode: null, followup_mode: null },
        staged_rewind: null,
        checkpoint_ids_by_transcript: {},
        checkpoints_by_transcript: {},
      } satisfies FlowRuntimeV3State;
    case "compact_orchestrator_session":
    case "set_orchestrator_auto_compaction":
    case "enqueue_native_followup":
    case "configure_native_queue":
      return null;
    case "rewind_orchestrator_turn_v3":
      return {
        flow_id: flowId,
        action: String(params.action ?? "apply"),
        target_transcript_id: Number(params.target_transcript_id ?? 0),
        deleted_transcript_count: 0,
        deleted_turn_diff_count: 0,
        new_session_id: null,
        files_reverted: Boolean(params.revert_files),
        staged: params.action === "stage",
        reverted_files: [],
        summary: `远端主机「${hostName}」已完成回退仿真`,
        staged_rewind: null,
      } satisfies RewindOrchestratorOutcome;
    case "ask_side_question":
      return {
        flow_id: flowId,
        runtime_id: defaultRuntimeId,
        route: defaultRuntimeId === "claude-code" ? "native" : "ephemeral-fork",
        answer: `远端主机「${hostName}」支线只读回复：针对「${String(params.question ?? "").trim()}」，当前主会话未受影响。`,
        model_id: null,
      } satisfies SideQuestionOutcome;
    case "get_session_turn_diffs":
      return buildInitialTurnDiffs(flowId, defaultRuntimeId);
    default:
      return undefined;
  }
}

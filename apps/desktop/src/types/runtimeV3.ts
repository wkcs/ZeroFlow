/**
 * 多运行时适配 v3 Phase 3A 前端强类型契约 DTO：
 * 与 Rust `zf-store::runtime_v3_store`、`zf-orchestrator::orchestrator_native_ops` 及
 * `zf-workbench::service_runtime_v3` / `service_runtime_v3_ops` 序列化字段 1:1 严格对齐。
 */

import type { SteeringMode } from "../runtimeV3Types";

/** 运行时底层会话传输协议形态（3.2.0 含插件私有环回 HTTP）。 */
export type RuntimeTransportMode =
  | "native-stream"
  | "app-server"
  | "acp"
  | "one-shot-cli"
  | "loopback-http";

/** 运行时原生回滚能力分级（严禁虚标文件回滚；`"none"` 时前端彻底隐藏回退入口）。 */
export type RewindSupport = "none" | "history-only" | "history-and-files";

/** 原生 `/btw` 支线问答路由模式。 */
export type SideQuestionMode = "none" | "native" | "ephemeral-fork";

/** 原生一步或两阶段回滚动作。 */
export type RewindAction = "apply" | "stage" | "unrevert" | "commit";

/** 运行时原生队列投放策略。 */
export type QueueDeliveryMode = "one-at-a-time" | "all";

/** 上下文压缩生命周期阶段。 */
export type CompactionPhase = "started" | "delta" | "completed" | "failed";

/** 运行时原生 Hook 能力位（与后端 `HookCapabilitiesDto` 严格对齐）。 */
export interface HookCapabilities {
  pre_tool_use: boolean;
  post_tool_use: boolean;
  session_start: boolean;
  pre_compact: boolean;
}

/** 运行时精细能力声明（含 Phase 3A 全部 7 个能力位，与后端 `RuntimeCapabilityDto` 严格对齐）。 */
export interface RuntimeCapability {
  transport: RuntimeTransportMode;
  supports_resume: boolean;
  supports_fork?: boolean;
  supports_followup: boolean;
  steering?: SteeringMode;
  supports_mcp: boolean;
  supports_tool_policy: boolean;
  supports_reasoning_effort: boolean;
  supports_compact: boolean;
  supports_compact_instructions?: boolean;
  supports_context_usage?: boolean;
  supports_orthogonal_plan?: boolean;
  supports_native_subagents?: boolean;
  supports_stop_subagent?: boolean;
  supports_live_option_update?: boolean;
  supports_live_permission_callback?: boolean;
  supports_user_input_callback?: boolean;
  skill_delivery: "native-roots" | "prompt-index-only";
  instructions_each_start: boolean;
  hooks: HookCapabilities;
  /** Phase 3A：原生回滚能力分级 */
  rewind?: RewindSupport;
  /** Phase 3A：是否支持两阶段暂存回滚（`stage` / `unrevert` / `commit`） */
  supports_staged_rewind?: boolean;
  /** Phase 3A：原生 `/btw` 支线问答模式 */
  side_question?: SideQuestionMode;
  /** Phase 3A：是否支持运行时原生轮次/会话 Diff */
  supports_turn_diff?: boolean;
  /** Phase 3A：是否支持运行时原生自动压缩开关 */
  supports_auto_compaction_toggle?: boolean;
  /** Phase 3A：是否支持运行时原生跟进队列投递 */
  supports_native_followup_queue?: boolean;
  /** Phase 3A：是否支持配置运行时原生队列投放模式与清空 */
  supports_queue_mode?: boolean;
}

/** 原生上下文占用快照（同时对齐后端 `StoredContextUsage` 与流式 `context_usage` 增量载荷）。 */
export interface ContextUsageSnapshot {
  used_tokens: number;
  context_window: number;
  auto_compact_window?: number | null;
  cache_read_tokens: number;
  cache_write_tokens: number;
  breakdown_json?: string | null;
  updated_at: string;
}

/** 流式 `compaction_status` 事件载荷（与后端 `serialize_compaction_status_delta` 1:1 对齐）。 */
export interface CompactionStatusEvent {
  phase: CompactionPhase;
  summary?: string | null;
  error?: string | null;
  pre_tokens?: number | null;
  post_tokens?: number | null;
  updated_at?: string;
}

/** 运行时原生轮次 Diff 单文件条目（与后端 `FileDiffEntryDto` 1:1 对齐）。 */
export interface FileDiffEntry {
  path: string;
  old_path?: string | null;
  status: "added" | "modified" | "deleted" | "renamed" | string;
  unified_diff: string;
  additions: number;
  deletions: number;
}

/** 运行时原生轮次/会话 Diff 记录（与后端 `TurnDiffRecordDto` 1:1 对齐）。 */
export interface TurnDiffRecord {
  flow_id: string;
  scope_key: string;
  turn_id: string;
  runtime_id: string;
  unified_diff?: string | null;
  files: FileDiffEntry[];
  files_json?: string;
  is_cumulative: boolean;
  updated_at: string;
}

/** 两阶段原生回滚的持久化暂存状态（与后端 `StagedRewindState` 1:1 对齐）。 */
export interface StagedRewindState {
  target_transcript_id: number;
  checkpoint_id: string;
  revert_files: boolean;
  staged_at: string;
}

/** 持久化于编排对话记录元数据中的运行时原生回滚/分叉锚点（与后端 `StoredNativeCheckpoint` 1:1 对齐）。 */
export interface StoredNativeCheckpoint {
  runtime_id: string;
  checkpoint_id: string;
  turn_id: string;
  user_message_id?: string | null;
  fingerprint?: string | null;
  occurrence?: number | null;
  includes_files: boolean;
}

/** 会话原生队列投放策略快照（与后端 `QueueModesSnapshot` 1:1 对齐）。 */
export interface QueueModesSnapshot {
  steering_mode?: QueueDeliveryMode | string | null;
  followup_mode?: QueueDeliveryMode | string | null;
}

/** 指定 Flow 编排会话的 Phase 3A 原生状态全量快照（与后端 `FlowRuntimeV3State` 1:1 对齐）。 */
export interface FlowRuntimeV3State {
  flow_id: string;
  active_runtime_id?: string | null;
  vendor_session_id?: string | null;
  has_native_session: boolean;
  context_usage?: ContextUsageSnapshot | null;
  auto_compaction_enabled?: boolean | null;
  queue_modes: QueueModesSnapshot;
  staged_rewind?: StagedRewindState | null;
  /** 对话记录 ID（JSON 字符串键）到原生检查点主键的映射 */
  checkpoint_ids_by_transcript: Record<string, string>;
  /** 对话记录 ID（JSON 字符串键）到完整原生检查点记录的映射 */
  checkpoints_by_transcript?: Record<string, StoredNativeCheckpoint>;
}

/** 原生编排会话回退执行结果（与后端 `RewindOrchestratorOutcome` 1:1 对齐）。 */
export interface RewindOrchestratorOutcome {
  flow_id: string;
  action: RewindAction | string;
  target_transcript_id: number;
  deleted_transcript_count: number;
  deleted_turn_diff_count: number;
  new_session_id?: string | null;
  files_reverted: boolean;
  staged: boolean;
  reverted_files: string[];
  summary?: string | null;
  staged_rewind?: StagedRewindState | null;
}

/** 原生 `/btw` 支线问答单条追问历史（与后端 `SideQuestionTurnDto` 1:1 对齐）。 */
export interface SideQuestionTurn {
  role: "user" | "assistant" | string;
  content: string;
}

/** 原生 `/btw` 支线问答执行结果（与后端 `SideQuestionOutcome` 1:1 对齐）。 */
export interface SideQuestionOutcome {
  flow_id: string;
  runtime_id: string;
  route: "native" | "ephemeral-fork" | string;
  answer: string;
  model_id?: string | null;
}

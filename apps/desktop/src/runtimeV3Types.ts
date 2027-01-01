/**
 * 多运行时适配 v3 前端契约类型（与 Rust `service_runtime_v3.rs`、`permission_gateway.rs`、
 * `subagent_tracker.rs` 序列化字段 1:1 严格锁定）。
 */

/** 运行时认证三态（`unknown` 保持就绪可用，绝不误判为需登录）。 */
export type AuthState = "authenticated" | "unauthenticated" | "unknown";

/** 模型选项偏好记忆记录（与 Rust `ModelOptionPreferenceDto` 1:1 对齐）。 */
export interface ModelOptionPreferenceRecord {
  runtime_id: string;
  canonical_model_id: string;
  reasoning_effort: string | null;
  extra_options: Record<string, string>;
  updated_at: string;
}

/** 斜杠命令描述符（含别名与仅插入标记，与 Rust `SlashCommandDescriptorDto` 1:1 对齐）。 */
export interface SlashCommandDescriptor {
  name: string;
  description?: string | null;
  argument_hint?: string | null;
  kind: "command" | "skill" | "mcp_prompt" | string;
  source?: string | null;
  aliases?: string[];
  insert_only?: boolean;
}

/** 模型描述符（含 v3 泛化动态选项 `options`，与 Rust `ModelDescriptorDto` 1:1 对齐）。 */
export interface ModelDescriptor {
  id: string;
  display_name: string;
  context_window: number;
  description?: string | null;
  is_default: boolean;
  default_reasoning_effort?: string | null;
  supported_reasoning_efforts: string[];
  /** 模型级泛化动态选项（思考等级、速度档与扩展开关） */
  options?: OptionDescriptor[];
}

/** `zeroflow://commands-updated` 活会话实时命令流载荷。 */
export interface RuntimeCommandsUpdatedPayload {
  flow_id: string;
  workspace_id: string;
  runtime_id: string;
  commands: SlashCommandDescriptor[];
}

/** 权限模式执行机制标签（原厂 / Hook 拦截 / 回调审批 / 混合）。 */
export type PermissionEnforcement = "native" | "hook-enforced" | "acp-callback" | "hybrid";

/** 运行时原生权限模式描述符（原样保留原厂 ID 与展示名）。 */
export interface PermissionModeDescriptor {
  id: string;
  label: string;
  description?: string | null;
  rank: number;
  is_plan: boolean;
  enforcement: PermissionEnforcement;
  requires_restart: boolean;
}

/** 动态选项互斥约束。 */
export interface OptionConflict {
  option_id: string;
  value: string;
}

/** 动态选项候选项。 */
export interface OptionChoice {
  value: string;
  label: string;
  description?: string | null;
  conflicts_with?: OptionConflict[];
}

/** 动态选项控件类型。 */
export type OptionKind = "select" | "boolean";

/** 动态选项语义角色。 */
export type OptionRole = "reasoning" | "speed" | "mode" | "other";

/** 泛化动态选项描述符（承载思考等级、速度档与模型族扩展选项）。 */
export interface OptionDescriptor {
  id: string;
  label: string;
  kind: OptionKind;
  role: OptionRole;
  choices: OptionChoice[];
  current_value?: string | null;
  idle_only?: boolean;
}

/** 动态选项键值入参。 */
export interface OptionValue {
  id: string;
  value: string;
}

/** 运行时中途插话（Steering）能力声明。 */
export type SteeringMode = "none" | "queue-only" | "inject-live" | "between-steps";

/** 会话交互模式（与权限模式正交）。 */
export type InteractionMode = "default" | "plan";

/** 原生子代理运行状态枚举。 */
export type SubagentStatus =
  | "running"
  | "waiting"
  | "parked"
  | "completed"
  | "failed"
  | "stopped";

/** 原生子代理执行记录（与 Rust `SubagentRunDto` 1:1 对齐）。 */
export interface SubagentRunRecord {
  subagent_id: string;
  flow_id: string;
  parent_turn_id: string;
  parent_subagent_id: string | null;
  parent_call_id: string | null;
  runtime_id: string;
  model_id: string | null;
  reasoning_effort: string | null;
  title: string;
  description: string | null;
  role_label: string | null;
  status: SubagentStatus;
  current_action: string | null;
  summary: string | null;
  error: string | null;
  input_tokens: number;
  output_tokens: number;
  tool_calls_count: number;
  started_at: string;
  updated_at: string;
  finished_at: string | null;
}

/** `subagent_lifecycle` 增量事件动作类型。 */
export type SubagentLifecycleAction = "started" | "merged" | "updated" | "finished";

/** `subagent_lifecycle` JSON 载荷（与 Rust `build_lifecycle_delta` 1:1 对齐）。 */
export interface SubagentLifecyclePayload {
  action: SubagentLifecycleAction;
  subagent_id: string;
  parent_turn_id: string;
  parent_subagent_id?: string | null;
  parent_call_id?: string | null;
  runtime_id: string;
  model_id?: string | null;
  reasoning_effort?: string | null;
  title: string;
  description?: string | null;
  role_label?: string | null;
  status: SubagentStatus;
  current_action?: string | null;
  summary?: string | null;
  error?: string | null;
  input_tokens: number;
  output_tokens: number;
  tool_calls_count: number;
  started_at: string;
  updated_at: string;
  finished_at?: string | null;
  replaces_provisional_id?: string | null;
}

/** 动态选项热更新生效结果。 */
export type OptionUpdateOutcome = "applied_live" | "apply_on_next_turn" | "requires_restart";

/** 更新会话运行时动态选项入参（精确区分字段省略 `undefined` 与显式清空 `null`）。 */
export interface UpdateFlowRuntimeOptionsInput {
  flow_id: string;
  workspace_id?: string;
  runtime_id?: string;
  model_id?: string;
  reasoning_effort?: string | null;
  permission_mode?: string | null;
  interaction_mode?: InteractionMode;
  clear_permission_mode?: boolean;
  clear_reasoning_effort?: boolean;
  extra_options?: OptionValue[];
}

/** 更新会话运行时动态选项权威回执（与 Rust `FlowRuntimeOptionsResultDto` 1:1 对齐）。 */
export interface FlowRuntimeOptionsResult {
  flow_id: string;
  permission_mode: string | null;
  interaction_mode: InteractionMode | string;
  reasoning_effort: string | null;
  extra_options?: Record<string, string>;
  options?: OptionDescriptor[];
  outcome: OptionUpdateOutcome;
}

/** `zeroflow://runtime-options-updated` 双形态事件载荷（持久化回执或热会话动态选项快照）。 */
export interface RuntimeOptionsUpdatedPayload {
  flow_id: string;
  workspace_id?: string;
  runtime_id?: string;
  permission_mode?: string | null;
  interaction_mode?: InteractionMode | string;
  reasoning_effort?: string | null;
  extra_options?: Record<string, string>;
  options?: OptionDescriptor[];
  outcome?: OptionUpdateOutcome;
}

/** 三路合一实时权限审批裁决枚举（严禁传入持久化全局放行指令）。 */
export type PermissionReplyDecision = "allow_once" | "allow_session" | "deny" | "cancel";

/** 提交实时权限审批裁决后的回执（与 Rust `RuntimePermissionResolveDto` 1:1 对齐）。 */
export interface RespondRuntimePermissionResult {
  primary_approval_id: string;
  outbound_decision: PermissionReplyDecision;
  recorded_grant_key: string | null;
  auto_approved_siblings: string[];
}

/** 权限请求来源通道。 */
export type PermissionRequestSource =
  | "native_callback"
  | "hook_pre_tool"
  | "mcp_permission_request";

/** 挂起中的实时权限审批摘要载荷（与 Rust `PendingPermissionSummary` 1:1 对齐）。 */
export interface RuntimePermissionRequestPayload {
  approval_id: string;
  flow_id: string;
  node_key: string;
  source: PermissionRequestSource;
  request_id: string | null;
  turn_id: string | null;
  session_generation: number | null;
  subagent_id: string | null;
  subagent_title: string | null;
  tool_name: string;
  tool_kind: string;
  title: string;
  command: string | null;
  target_paths: string[];
  arguments_json: string;
  plan_markdown: string | null;
  reason: string;
  is_destructive: boolean;
  destructive_reason: string | null;
  allow_session_grant: boolean;
  grant_key: string | null;
  created_at: string;
}

/** `zeroflow://permission-event` 事件载荷（与 Rust `PermissionGatewayEvent` 1:1 对齐）。 */
export type RuntimePermissionEventPayload =
  | ({ event: "opened" } & RuntimePermissionRequestPayload)
  | {
      event: "resolved";
      flow_id: string;
      approval_id: string;
      outbound_decision: PermissionReplyDecision | string;
      feedback: string | null;
      auto_approved: boolean;
    }
  | {
      event: "withdrawn";
      flow_id: string;
      approval_id: string;
      session_generation: number | null;
      reason: string;
    };

/**
 * 归一化 `UpdateFlowRuntimeOptionsInput`：
 * - 省略字段（`undefined`）绝不序列化键名，使后端保留原值；
 * - 显式传入 `null` 或 `clear_* = true` 时同时携带 `null` 与 `clear_* = true`，确保跨 IPC/RPC 清空语义无损。
 */
export function normalizeUpdateFlowRuntimeOptionsInput(
  input: UpdateFlowRuntimeOptionsInput
): UpdateFlowRuntimeOptionsInput {
  const out: UpdateFlowRuntimeOptionsInput = {
    flow_id: input.flow_id,
  };
  if (input.workspace_id !== undefined) out.workspace_id = input.workspace_id;
  if (input.runtime_id !== undefined) out.runtime_id = input.runtime_id;
  if (input.model_id !== undefined) out.model_id = input.model_id;
  if (input.interaction_mode !== undefined) out.interaction_mode = input.interaction_mode;
  if (input.extra_options !== undefined) out.extra_options = input.extra_options;

  if (input.permission_mode === null || input.clear_permission_mode === true) {
    out.permission_mode = null;
    out.clear_permission_mode = true;
  } else if (input.permission_mode !== undefined) {
    out.permission_mode = input.permission_mode;
  }

  if (input.reasoning_effort === null || input.clear_reasoning_effort === true) {
    out.reasoning_effort = null;
    out.clear_reasoning_effort = true;
  } else if (input.reasoning_effort !== undefined) {
    out.reasoning_effort = input.reasoning_effort;
  }

  return out;
}

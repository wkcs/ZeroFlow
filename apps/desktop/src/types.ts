export interface WorkspaceRecord {
  id: string;
  name: string;
  root_path: string;
  default_runtime: string;
  default_model?: string | null;
  default_reasoning_effort?: string | null;
  max_concurrency: number;
  skills: string[];
  mcps: string[];
  hooks: string[];
  cli_tools: string[];
  env: Record<string, string>;
  created_at: string;
}

export interface WorkspaceConfigInput {
  workspace_id: string;
  name: string;
  max_concurrency: number;
  skills: string[];
  mcps: string[];
  hooks: string[];
  cli_tools: string[];
  env: Record<string, string>;
}

export interface FlowRecord {
  flow_id: string;
  workspace_id: string;
  workflow_id: string;
  workflow_name: string;
  workflow_version: string;
  status: string;
  workflow_yaml: string;
  inputs_json: string;
  /** 后端根据首条用户消息与工作流带入信息总结生成的会话标题 */
  session_title?: string | null;
  orchestrator_session_id: string | null;
  active_node_key: string | null;
  total_reworks: number;
  total_human_turns: number;
  created_at: string;
  updated_at: string;
}

export type NodeKind = "start" | "end" | "task" | "workflow";

export type OutputKind = "next" | "error" | "end" | "branch";

export interface OutputPortSpec {
  id: string;
  kind: OutputKind | string;
  label: string;
  condition?: string | null;
}

export interface NodeRecord {
  flow_id: string;
  node_key: string;
  parent_node_key: string | null;
  node_id: string;
  title: string;
  dir_rel_path: string;
  kind: NodeKind | string;
  is_dynamic: boolean;
  mode: string;
  status: string;
  depends_on: string[];
  outputs: OutputPortSpec[];
  active_output: string | null;
  agent_id: string | null;
  runtime_id: string | null;
  model_id: string | null;
  resume_session_id: string | null;
  last_summary: string | null;
  attempts: number;
  rework_count: number;
  /** 人工评审打回触发的返工次数，与自动返工预算隔离计数 */
  review_rework_count?: number;
  human_turns: number;
  started_at: string | null;
  finished_at: string | null;
}

export interface EdgeRecord {
  flow_id: string;
  edge_id: string;
  scope_node_key: string | null;
  source_key: string;
  source_output: string;
  target_key: string;
  label: string | null;
  active: boolean;
}

export interface ArtifactLineageRef {
  artifact_key: string;
  version: number;
  blake3: string;
}

export interface ArtifactVersionRecord {
  flow_id: string;
  artifact_key: string;
  version: number;
  node_key: string;
  name: string;
  artifact_type: "markdown" | "code" | "data" | "binary";
  relative_path: string;
  blake3: string;
  size_bytes: number;
  mime: string;
  stale?: boolean;
  derived_from?: ArtifactLineageRef[];
  produced_by_span_id?: string | null;
  model_id?: string | null;
  template_version?: string | null;
  git_checkpoint_ref: string | null;
  changed_files: string[];
  registered_by: string;
  created_at: string;
}

export interface ArtifactPreview {
  artifact_key: string;
  version: number;
  artifact_type: "markdown" | "code" | "binary" | string;
  relative_path: string;
  mime: string;
  size_bytes: number;
  encoding: "utf8" | "base64" | "unsupported";
  content: string;
  truncated: boolean;
}

export type ApprovalKind =
  | "question"
  | "permission"
  | "plan_gate"
  | "artifact_review"
  | "graph_patch";
export type ApprovalStatus = "pending" | "resolved" | "cancelled";

export interface AskOption {
  label: string;
  description?: string;
  preview?: string | null;
}

export interface AskQuestionItem {
  header: string;
  question: string;
  options: AskOption[];
  multi_select?: boolean;
  multiSelect?: boolean;
}

export interface QuestionField {
  key: string;
  label: string;
  field_type: "single_select" | "multi_select" | "text" | "confirm";
  required: boolean;
  options: string[];
  default_value?: unknown;
}

export interface PlanGateTaskSummary {
  id: string;
  title: string;
  depends_on: string[];
  agent?: string | null;
  runtime?: string | null;
  model?: string | null;
  brief?: string | null;
}

export type GraphPatchOp =
  | {
      op: "insert_node";
      id: string;
      title: string;
      agent?: string | null;
      runtime?: string | null;
      model?: string | null;
      prompt_brief?: string | null;
      depends_on?: string[];
      insert_before?: string | null;
    }
  | {
      op: "skip_node";
      node_key: string;
      reason?: string | null;
    }
  | {
      op: "rerun_node";
      node_key: string;
      reason?: string | null;
    }
  | {
      op: "add_edge";
      source_key: string;
      target_key: string;
      label?: string | null;
    }
  | {
      op: "remove_edge";
      source_key: string;
      target_key: string;
    };

export interface GraphPatchTx {
  scope_node_key?: string | null;
  reason?: string;
  ops: GraphPatchOp[];
}

export interface GraphPatchOutcome {
  flow_id: string;
  scope_node_key: string | null;
  applied_ops: number;
  affected_nodes: string[];
}

export type ApprovalPayload =
  | {
      kind: "question";
      questions?: AskQuestionItem[];
      title?: string;
      prompt?: string;
      fields?: QuestionField[];
    }
  | {
      kind: "permission";
      title: string;
      action: string;
      resource: string;
      reason: string;
    }
  | {
      kind: "plan_gate";
      title: string;
      summary: string;
      tasks: PlanGateTaskSummary[];
      max_concurrency?: number | null;
    }
  | {
      kind: "artifact_review";
      title: string;
      artifact_key: string;
      artifact_type: "markdown" | "code" | "binary";
      patchset_version: number;
      compare_from_version: number | null;
    }
  | {
      kind: "graph_patch";
      title: string;
      reason: string;
      proposed_by: string;
      patch: GraphPatchTx;
    };

export interface DraftInlineComment {
  file_path: string;
  side: "old" | "new";
  line_start: number;
  line_end: number;
  quoted_snippet: string;
  body: string;
  severity: "info" | "suggestion" | "blocker";
}

export type ApprovalVerdict =
  | { verdict: "answered"; answers: Record<string, unknown>; notes?: Record<string, string> }
  | { verdict: "dismissed"; reason?: string }
  | { verdict: "allow_once" }
  | { verdict: "allow_for_node" }
  | { verdict: "allow_for_flow" }
  | { verdict: "deny"; reason: string }
  | { verdict: "approve"; summary?: string; resolve_open_blockers?: boolean }
  | {
      verdict: "approve_plan";
      summary?: string;
      tasks: PlanGateTaskSummary[];
      max_concurrency?: number | null;
    }
  | { verdict: "request_changes"; summary: string; comments: DraftInlineComment[] }
  | { verdict: "comment"; summary: string; comments: DraftInlineComment[] };

export interface ApprovalRecord {
  approval_id: string;
  flow_id: string;
  node_key: string;
  kind: ApprovalKind;
  status: ApprovalStatus;
  payload: ApprovalPayload;
  verdict: ApprovalVerdict | null;
  resume_session_id: string | null;
  created_at: string;
  resolved_at: string | null;
}

export interface InlineCommentThread {
  thread_id: string;
  flow_id: string;
  artifact_key: string;
  patchset_version: number;
  file_path: string;
  side: "old" | "new";
  line_start: number;
  line_end: number;
  quoted_snippet: string;
  severity: "info" | "suggestion" | "blocker";
  status: "open" | "resolved";
  comments: Array<{
    author: string;
    created_at: string;
    body: string;
  }>;
}

export interface TranscriptItemRecord {
  id: number;
  flow_id: string;
  channel: string;
  node_key: string | null;
  attempt: number;
  role: string;
  runtime_id: string | null;
  model_id: string | null;
  content: string;
  metadata_json: string;
  created_at: string;
}

export interface AgentSessionRecord {
  run_id: string;
  flow_id: string;
  node_key: string;
  role: string;
  title: string;
  agent_id: string | null;
  runtime_id: string;
  model_id: string | null;
  dispatched_by_run_id: string | null;
  dispatched_by_node_key: string | null;
  dispatched_by_session_id: string | null;
  vendor_session_id: string | null;
  status: string;
  brief: string;
  last_summary: string | null;
  parent_notified: boolean;
  attempt: number;
  created_at: string;
  updated_at: string;
  finished_at: string | null;
}

export interface FlowDetail {
  flow: FlowRecord;
  nodes: NodeRecord[];
  edges: EdgeRecord[];
  artifacts: ArtifactVersionRecord[];
  approvals: ApprovalRecord[];
  agent_sessions: AgentSessionRecord[];
  package_agents?: AgentProfile[];
  readme_md: string;
  resume_md: string;
  orchestrator_busy: boolean;
  active_nodes: string[];
}

export interface ModelDescriptor {
  id: string;
  display_name: string;
  context_window: number;
  description?: string | null;
  is_default: boolean;
  default_reasoning_effort?: string | null;
  supported_reasoning_efforts: string[];
}

export interface SlashCommandDescriptor {
  name: string;
  description?: string | null;
  argument_hint?: string | null;
  kind: "command" | "skill" | string;
  source?: string | null;
}

export interface RuntimeCommandsResult {
  runtime_id: string;
  supports_compact: boolean;
  commands: SlashCommandDescriptor[];
  scanned_at: string;
}

/** 运行时原生 Hook 能力位（与后端 HookCapabilitiesDto 严格对齐） */
export interface HookCapabilities {
  pre_tool_use: boolean;
  post_tool_use: boolean;
  session_start: boolean;
  pre_compact: boolean;
}

/** 运行时精细能力声明（与后端 RuntimeCapabilityDto 严格对齐） */
export interface RuntimeCapability {
  transport: "native-stream" | "app-server" | "acp" | "one-shot-cli";
  supports_resume: boolean;
  supports_followup: boolean;
  supports_mcp: boolean;
  supports_tool_policy: boolean;
  supports_reasoning_effort: boolean;
  supports_compact: boolean;
  skill_delivery: "native-roots" | "prompt-index-only";
  instructions_each_start: boolean;
  hooks: HookCapabilities;
}

export interface RuntimeInfo {
  id: string;
  display_name: string;
  cli_version: string | null;
  binary_path: string | null;
  online: boolean;
  authenticated: boolean;
  account_label: string | null;
  status_message: string | null;
  capabilities: RuntimeCapability;
  models: ModelDescriptor[];
  slash_commands?: SlashCommandDescriptor[];
}

export type RuntimeStatus = "ready" | "need_login" | "offline" | "disabled";

export interface RuntimeView {
  runtime_id: string;
  display_name: string;
  adapter_id: string;
  enabled: boolean;
  status: RuntimeStatus;
  binary_path: string | null;
  default_model: string | null;
  default_reasoning_effort: string | null;
  env: Record<string, string>;
  extra_args: string[];
  last_scanned_at: string | null;
  scan: RuntimeInfo | null;
}

export interface RuntimeConfigInput {
  runtime_id: string;
  display_name?: string;
  enabled: boolean;
  binary_path?: string | null;
  default_model?: string | null;
  default_reasoning_effort?: string | null;
  env: Record<string, string>;
  extra_args: string[];
  rescan?: boolean;
}

export interface PluginDescriptor {
  name: string;
  version: string;
  state: string;
  tier: "core" | "normal" | string;
  removable: boolean;
  loaded: boolean;
  source_dir?: string | null;
  error?: string | null;
  category: string;
  description: string;
  interfaces: string[];
  attributes: Record<string, string>;
  origin?: string | null;
  loader?: string | null;
  trust_level?: "core" | "verified" | "community" | "dev" | string | null;
  spec?: string | null;
}

export interface SecurityPolicyStatus {
  mode: "strict" | "permissive" | "dev" | string;
  locked_by_policy: boolean;
  lock_reason?: string | null;
  allowed_sources: string[];
  require_locked: boolean;
  require_auditor: boolean;
  allow_unsigned_native: boolean;
  allow_cargo_source_build: boolean;
  npm_ignore_scripts: boolean;
  warnings: string[];
}

export interface InstallPluginRequest {
  spec: string;
  approve_permissions?: boolean;
  confirm_cargo_build?: boolean;
}

export type InstallPluginResponse =
  | {
      status: "installed";
      plugin: PluginDescriptor;
      locked_origin: string;
      plugins: PluginDescriptor[];
    }
  | {
      status: "permission_approval_required";
      plugin_name: string;
      origin: string;
      permissions: Record<string, unknown>;
    }
  | {
      status: "cargo_build_confirmation_required";
      crate_name: string;
      reasons: string[];
    };

export interface IndexedTool {
  qualified_name: string;
  plugin_name: string;
  plugin_slug: string;
  raw_name: string;
  description: string;
  input_schema_json: string;
}

export interface IndexedCommand {
  command: string;
  plugin_name: string;
  description: string;
  argument_hint?: string | null;
}

export interface IndexedHook {
  point: string;
  priority: number;
  plugin_name: string;
}

export interface IndexedWorkflowNode {
  node_type: string;
  plugin_name: string;
  display_name: string;
  description: string;
  input_schema_json: string;
  output_schema_json: string;
}

/** 插件 UI 扩展渲染层级：L1 声明式原生组件 vs L2 隔离 iframe 微前端。 */
export type UiLayer = "declarative" | "iframe";

/** 插件 UI 扩展插槽位置。 */
export type UiSlotKind =
  | "sidebar"
  | "drawer-tab"
  | "node-inspector"
  | "statusbar-item"
  | "message-card"
  | "node-summary";

/** 已索引的插件桌面端 UI 扩展插槽描述。 */
export interface IndexedUiSlot {
  plugin_name: string;
  plugin_slug: string;
  slot_id: string;
  kind: UiSlotKind;
  layer: UiLayer;
  title: string;
  icon?: string | null;
  entry_rel_path?: string | null;
  order: number;
}

/** 渲染插件 L1 声明式 UI 插槽入参。 */
export interface RenderPluginUiInput {
  plugin_name: string;
  slot_id: string;
  context?: Record<string, unknown>;
}

/** 调用插件 UI 插槽动作入参。 */
export interface InvokePluginUiActionInput {
  plugin_name: string;
  slot_id: string;
  action_id: string;
  payload?: unknown;
  context?: Record<string, unknown>;
}

/** 调用插件 UI 插槽动作返回结果。 */
export interface InvokePluginUiActionResult {
  plugin_name: string;
  slot_id: string;
  action_id: string;
  result: unknown;
}

export interface PluginExtensionSnapshot {
  plugin_name: string;
  tools: IndexedTool[];
  commands: IndexedCommand[];
  hooks: IndexedHook[];
  workflow_nodes: IndexedWorkflowNode[];
  settings_schema_json?: string | null;
  ui_slots?: IndexedUiSlot[];
}

export interface PluginConfigView {
  plugin_name: string;
  settings_schema?: Record<string, unknown> | null;
  values: Record<string, unknown>;
  secret_fields_set: string[];
  warning?: string | null;
}

export interface SavePluginConfigInput {
  plugin_name: string;
  values: Record<string, unknown>;
}

export interface ExecutePluginCommandInput {
  command: string;
  args: string;
  flow_id?: string | null;
  workspace_id?: string | null;
}

export interface ExecutePluginCommandResult {
  command: string;
  plugin_name: string;
  output: string;
}

/** `zf.bundle` 组合包中的代码插件条目（配置叠加层严禁包含明文密钥）。 */
export interface BundlePluginEntry {
  spec: string;
  name?: string | null;
  enabled: boolean;
  config_overlay: Record<string, unknown>;
}

/** `zf.bundle` 组合包引用的 `.zfw` 业务资产包条目。 */
export interface BundleAssetRef {
  id: string;
  version?: string | null;
  source?: string | null;
  enabled: boolean;
}

/** `zf.bundle` 环境 Profile 覆盖定义。 */
export interface BundleProfile {
  description?: string | null;
  enable_plugins: string[];
  disable_plugins: string[];
  config_overrides: Record<string, Record<string, unknown>>;
}

/** `zf.bundle` 组合包清单。 */
export interface ZfBundleManifest {
  schema: number;
  id: string;
  name: string;
  version: string;
  description: string;
  author?: string | null;
  plugins: BundlePluginEntry[];
  asset_packages: BundleAssetRef[];
  profiles: Record<string, BundleProfile>;
}

/** 已保存落盘的 `zf.bundle` 组合包记录。 */
export interface SavedBundleRecord {
  manifest: ZfBundleManifest;
  active_profile?: string | null;
  updated_at: string;
}

/** 导出 `zf.bundle` 组合包入参。 */
export interface ExportPluginBundleInput {
  id: string;
  name: string;
  version: string;
  description: string;
  author?: string | null;
  include_asset_packages: boolean;
}

/** 导出 `zf.bundle` 组合包结果。 */
export interface ExportPluginBundleResult {
  manifest: ZfBundleManifest;
  toml_content: string;
}

/** 应用 `zf.bundle` 组合包入参（严禁暴露 `trust_store_path`）。 */
export interface ApplyPluginBundleInput {
  bundle_content: string;
  profile?: string | null;
  approve_permissions: boolean;
  confirm_cargo_build: boolean;
}

/** 组合包中单个插件条目的应用状态。 */
export type BundlePluginApplyStatus =
  | {
      status: "applied";
      plugin_name: string;
      spec: string;
      enabled: boolean;
      config_applied: boolean;
      warnings: string[];
    }
  | {
      status: "permission_approval_required";
      spec: string;
      plugin_name: string;
      origin: string;
      permissions: Record<string, unknown>;
    }
  | {
      status: "cargo_build_confirmation_required";
      spec: string;
      crate_name: string;
      reasons: string[];
    }
  | {
      status: "failed";
      spec: string;
      plugin_name?: string | null;
      error: string;
    };

/** 应用 `zf.bundle` 组合包的汇总结果。 */
export interface BundleApplyOutcome {
  bundle_id: string;
  active_profile?: string | null;
  plugin_results: BundlePluginApplyStatus[];
  asset_warnings: string[];
  all_succeeded: boolean;
  requires_confirmation: boolean;
}

/** 切换组合包 Profile 入参。 */
export interface SwitchBundleProfileInput {
  bundle_id: string;
  profile?: string | null;
}

/** 切换组合包 Profile 的执行结果。 */
export interface BundleSwitchOutcome {
  bundle_id: string;
  active_profile?: string | null;
  loaded_plugins: string[];
  unloaded_plugins: string[];
  skipped_core_plugins: string[];
  warnings: string[];
}

export interface AgentHookConfig {
  id: string;
  kind: "builtin" | "command";
  event: string;
  matcher: string;
  command: string;
  timeout_ms?: number | null;
  enabled: boolean;
}

export interface ToolsPolicy {
  allow_shell: boolean;
  allow_file_write: boolean;
  worktree_isolation?: string | null;
  disallowed_tools: string[];
  shell_mode?: "none" | "zf_only" | "readonly" | "isolated" | "full" | null;
  write_scope?: "none" | "stage_only" | "scoped_paths" | "isolated" | "workspace" | null;
  isolation?: "none" | "stage_dir" | "git_worktree" | "sandbox" | null;
  role_mission?: string | null;
  role_forbidden?: string[];
}

export interface AgentProfile {
  id: string;
  name: string;
  description: string;
  role_kind: "orchestrator" | "executor" | string;
  source: "builtin" | "plugin" | "custom" | string;
  plugin_id?: string | null;
  readonly?: boolean;
  runtime_id: string | null;
  model_id: string | null;
  reasoning_effort: string | null;
  skills: string[];
  mcps: string[];
  hooks: AgentHookConfig[];
  cli_tools: string[];
  tools_policy: ToolsPolicy;
  env: Record<string, string>;
  system_prompt: string;
  created_at: string;
  updated_at: string;
}

export interface AgentProfileInput {
  id: string;
  name: string;
  description: string;
  role_kind: string;
  runtime_id: string | null;
  model_id: string | null;
  reasoning_effort: string | null;
  skills: string[];
  mcps: string[];
  hooks: AgentHookConfig[];
  cli_tools: string[];
  tools_policy: ToolsPolicy;
  env: Record<string, string>;
  system_prompt: string;
}

export interface SharedSkill {
  id: string;
  name: string;
  description: string;
  source: string;
  plugin_id?: string | null;
  source_path: string | null;
  content_md: string;
  tags: string[];
  enabled: boolean;
  created_at: string;
  updated_at: string;
}

export interface SharedMcpServer {
  id: string;
  name: string;
  description: string;
  transport: "stdio" | "http" | "sse" | string;
  command: string | null;
  args: string[];
  url: string | null;
  headers: Record<string, string>;
  env: Record<string, string>;
  source: string;
  plugin_id?: string | null;
  enabled: boolean;
  tags: string[];
  created_at: string;
  updated_at: string;
}

export interface SharedMcpInput {
  id: string;
  name: string;
  description: string;
  transport: string;
  command: string | null;
  args: string[];
  url: string | null;
  headers: Record<string, string>;
  env: Record<string, string>;
  enabled: boolean;
  tags: string[];
}

export interface MergedConfigPreview {
  runtime: string;
  model: string | null;
  reasoning_effort: string | null;
  agent: string | null;
  skills: string[];
  hooks: string[];
  custom_hooks: AgentHookConfig[];
  mcp: string[];
  cli: string[];
  env: Record<string, string>;
  disallowed_tools: string[];
  tools_policy: ToolsPolicy;
}

export interface MarketEntry {
  id: string;
  name: string;
  version: string;
  publisher: string;
  description: string;
  tags: string[];
  archive_rel_path: string;
  blake3: string;
  signed?: boolean;
  kind?: string;
  source_kind?: string;
  workflow_ids?: string[];
  agent_ids?: string[];
  skill_ids?: string[];
  mcp_ids?: string[];
  hook_count?: number;
}

export interface AssetPluginSummary {
  plugin_id: string;
  name: string;
  version: string;
  publisher: string;
  description: string;
  tags: string[];
  origin: "official" | "imported" | string;
  enabled: boolean;
  signed: boolean;
  blake3: string;
  install_dir: string;
  workflow_count: number;
  agent_count: number;
  skill_count: number;
  mcp_count: number;
  hook_count: number;
  template_count: number;
  installed_at: string;
  updated_at: string;
}

export interface AssetWorkflow {
  id: string;
  local_id: string;
  name: string;
  version: string;
  publisher: string;
  description: string;
  tags: string[];
  source_kind: "official_plugin" | "imported_plugin" | "custom" | string;
  plugin_id: string | null;
  plugin_name: string | null;
  namespace: string | null;
  readonly: boolean;
  archive_rel_path: string;
  blake3: string;
  signed: boolean;
  entry_key: string;
  workflow_rel_path: string;
}

export interface AssetAgent {
  id: string;
  local_id: string;
  name: string;
  description: string;
  role_kind: "orchestrator" | "executor" | string;
  source_kind: "official_plugin" | "imported_plugin" | "builtin" | "custom" | string;
  plugin_id: string | null;
  plugin_name: string | null;
  namespace: string | null;
  readonly: boolean;
  runtime_id: string | null;
  model_id: string | null;
  reasoning_effort: string | null;
  skills: string[];
  mcps: string[];
  hooks_count: number;
  profile: AgentProfile;
}

export type TemplateCategory =
  | "planning"
  | "design"
  | "verification"
  | "retrospect"
  | "general";

export interface AssetTemplate {
  id: string;
  local_id: string;
  name: string;
  description: string;
  category: TemplateCategory | string;
  rel_path: string;
  source_kind: "official_plugin" | "imported_plugin" | "builtin" | "custom" | string;
  plugin_id: string | null;
  plugin_name: string | null;
  namespace: string | null;
  readonly: boolean;
  content_md: string;
  required_frontmatter: string[];
  required_sections: string[];
  source_path: string | null;
  updated_at: string;
}

export interface SharedTemplateInput {
  id: string;
  content_md: string;
}

export interface AssetMarketCatalog {
  workflows: AssetWorkflow[];
  agents: AssetAgent[];
  templates: AssetTemplate[];
  plugins: AssetPluginSummary[];
}

export interface ExportCustomAssetPluginInput {
  plugin_id: string;
  name: string;
  version: string;
  description?: string;
  tags?: string[];
  workflow_ids: string[];
  agent_ids: string[];
  extra_skill_ids?: string[];
  extra_mcp_ids?: string[];
  extra_template_ids?: string[];
  output_path: string;
}

export interface AssetPluginExportResult {
  plugin_id: string;
  version: string;
  output_path: string;
  blake3: string;
  workflow_count: number;
  agent_count: number;
  skill_count: number;
  mcp_count: number;
  hook_count: number;
  template_count: number;
}

export interface WorkflowValidationResult {
  valid: boolean;
  id?: string;
  version?: string;
  node_count?: number;
  error?: string;
}

export interface HostInfo {
  hostname: string;
  username: string;
  os: string;
  arch: string;
  home_dir: string;
  zeroflow_home: string;
  zf_version: string;
  path_sep: string;
}

export interface FsEntry {
  name: string;
  path: string;
  is_dir: boolean;
  is_symlink: boolean;
  size_bytes: number;
  is_git_repo: boolean;
  has_skill_md: boolean;
}

export interface FsDirListing {
  path: string;
  parent: string | null;
  home_dir: string;
  path_sep: string;
  entries: FsEntry[];
}

export type RemoteKind = "ssh" | "wsl";

export interface RemoteTarget {
  id: string;
  kind: RemoteKind;
  label: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
}

export interface RemoteProfile {
  id: string;
  kind: RemoteKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
  last_connected_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface RemoteProfileInput {
  id?: string | null;
  kind: RemoteKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
}

export interface SshConfigHost {
  alias: string;
  hostname: string | null;
  user: string | null;
  port: number | null;
  identity_file: string | null;
  proxy_jump: string | null;
  source_file: string;
}

export interface WslDistroInfo {
  name: string;
  state: string;
  version: number;
  is_default: boolean;
}

export type RemoteConnectionPhase =
  | "connecting"
  | "probing"
  | "deploying"
  | "starting"
  | "connected"
  | "reconnecting"
  | "disconnected"
  | "error";

export interface RemoteConnectionStatus {
  phase: RemoteConnectionPhase;
  message: string;
  error_code?: string | null;
  detected_os?: string | null;
  detected_arch?: string | null;
  checked_paths: string[];
  expected_local_binary_path?: string | null;
  remote_binary_used?: string | null;
  remote_has_cargo?: boolean;
  remote_has_curl?: boolean;
  can_auto_install_rust?: boolean;
  host_info?: HostInfo | null;
  logs: string[];
}

export interface WindowContext {
  mode: "local" | "remote";
  window_label: string;
  target: RemoteTarget | null;
  status: RemoteConnectionStatus;
  host_info: HostInfo | null;
}

export interface OpenRemoteWindow {
  window_label: string;
  target: RemoteTarget;
  status: RemoteConnectionStatus;
  reused_existing: boolean;
}

export interface RemoteInventory {
  saved_profiles: RemoteProfile[];
  ssh_config_hosts: SshConfigHost[];
  wsl_distros: WslDistroInfo[];
  wsl_supported: boolean;
  open_windows: OpenRemoteWindow[];
  local_remote_bins_dir: string;
}

export interface RemoteProbeResult {
  reachable: boolean;
  os: string | null;
  arch: string | null;
  hostname: string | null;
  username: string | null;
  home_dir: string | null;
  zf_binary: string | null;
  zf_version: string | null;
  zf_protocol: number | null;
  zf_build_id?: string | null;
  supports_attach?: boolean;
  daemon_running?: boolean;
  daemon_pid?: number | null;
  has_prev_backup?: boolean;
  local_deploy_candidate: string | null;
  message: string;
  logs: string[];
}

export interface ChatAttachmentUpload {
  id: string;
  name: string;
  mime: string;
  size: number;
  data_base64: string;
  width?: number;
  height?: number;
  thumbnail_data_url?: string;
}

export interface ChatAttachmentPreview {
  name: string;
  relative_path: string;
  mime: string;
  size_bytes: number;
  encoding: "utf8" | "base64" | "unsupported";
  content: string;
  truncated: boolean;
}

export interface FlowStageOverview {
  node_key: string;
  title: string;
  kind: string;
  is_dynamic: boolean;
  status: string;
  child_total: number;
  child_done: number;
}

export interface FlowOverview {
  workspace_id: string;
  workspace_name: string;
  workspace_root_path: string;
  flow: FlowRecord;
  total_nodes: number;
  completed_nodes: number;
  running_nodes: number;
  failed_nodes: number;
  interrupted_nodes: number;
  waiting_nodes: number;
  dynamic_nodes: number;
  pending_approvals: number;
  orchestrator_busy: boolean;
  active_nodes: string[];
  stages: FlowStageOverview[];
}

export type ConfigProvenanceLayer =
  | "core"
  | "runtime"
  | "workspace"
  | "workflow"
  | "agent"
  | "node";

export interface ConfigProvenanceItem {
  field: string;
  label: string;
  value: string;
  source_layer: ConfigProvenanceLayer | string;
  source_detail: string;
}

export interface EffectiveNodeConfigInput {
  workspace_id?: string | null;
  agent_ref?: string | null;
  workflow_runtime?: string | null;
  workflow_model?: string | null;
  workflow_reasoning_effort?: string | null;
  workflow_skills?: string[];
  workflow_mcp?: string[];
  node_runtime?: string | null;
  node_model?: string | null;
  node_reasoning_effort?: string | null;
  node_skills?: string[];
  node_mcp?: string[];
  node_prompt_brief?: string | null;
}

export interface EffectiveNodeConfig {
  runtime: string;
  model: string | null;
  reasoning_effort: string | null;
  agent: string | null;
  skills: string[];
  mcp: string[];
  hooks: string[];
  prompt_brief: string | null;
  provenance: ConfigProvenanceItem[];
}

export interface SaveSharedSkillInput {
  id: string;
  name: string;
  description?: string;
  content_md: string;
  tags?: string[];
}

export interface McpDiscoveredTool {
  name: string;
  description?: string | null;
}

export interface McpTestResult {
  ok: boolean;
  latency_ms: number;
  server_name?: string | null;
  server_version?: string | null;
  tools: McpDiscoveredTool[];
  message: string;
}

export interface NodeOverrideInput {
  workspace_id: string;
  flow_id: string;
  node_key: string;
  agent_id?: string | null;
  runtime_id?: string | null;
  model_id?: string | null;
  reasoning_effort?: string | null;
  prompt_brief?: string | null;
  skills?: string[];
}

// ============================================================================
// v4.0 M3: 运行介入档位 / 容错自愈 / Watchdog 健康 / Worktree 生命周期 / 度量 / 外部通知
// ============================================================================

export type AutonomyProfile = "strict" | "standard" | "unattended_overnight";

export interface ResiliencePolicy {
  max_auto_retries: number;
  retry_backoff_secs: number;
  fallback_chain: string[];
  notify_on_blocker: boolean;
}

export type NotificationChannelKind =
  | "im_channel"
  | "webhook"
  | "feishu"
  | "dingtalk"
  | "slack"
  | "wecom";

export interface NotificationChannel {
  id: string;
  name: string;
  kind: NotificationChannelKind;
  /** 绑定的全局 IM 通道账号 ID（允许复用已被 Bot 绑定的 IM 账号，直发不经 AI）。 */
  channel_account_id: string;
  /** 推送目标 ID（如群聊 `oc_...` 或用户 `ou_...`）。 */
  target_id: string;
  /** 可选目标展示名称。 */
  target_label?: string | null;
  webhook_url?: string;
  secret?: string | null;
  enabled: boolean;
  events: string[];
  created_at: string;
  updated_at: string;
}

export interface NotificationChannelInput {
  id?: string | null;
  name: string;
  kind?: NotificationChannelKind;
  channel_account_id: string;
  target_id: string;
  target_label?: string | null;
  webhook_url?: string;
  secret?: string | null;
  enabled: boolean;
  events: string[];
}

export interface NotificationTestResult {
  ok: boolean;
  latency_ms: number;
  status_code?: number | null;
  message: string;
}

export interface NodeMetricRecord {
  id: number;
  flow_id: string;
  node_key: string;
  attempt: number;
  runtime_id: string;
  model_id: string | null;
  status: string;
  duration_ms: number;
  input_tokens: number;
  output_tokens: number;
  /** 标记 Token 用量是否由文本长度粗略估算 */
  tokens_estimated?: boolean;
  estimated_cost_usd: number;
  retry_count: number;
  fallback_used: boolean;
  created_at: string;
}

export interface RuntimeMetricBucket {
  runtime_id: string;
  model_id: string;
  runs: number;
  failures: number;
  total_duration_ms: number;
  total_tokens: number;
  estimated_cost_usd: number;
}

export interface NodeMetricBucket {
  node_key: string;
  runs: number;
  failures: number;
  avg_duration_ms: number;
  total_retries: number;
  estimated_cost_usd: number;
}

export interface FlowMetricsSummary {
  scope_flow_id: string | null;
  total_runs: number;
  completed_runs: number;
  failed_runs: number;
  first_pass_rate: number;
  total_duration_ms: number;
  avg_node_duration_ms: number;
  total_retries: number;
  total_fallbacks: number;
  total_reworks: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_estimated_cost_usd: number;
  by_runtime: RuntimeMetricBucket[];
  by_node: NodeMetricBucket[];
  recent: NodeMetricRecord[];
}

export interface WorktreeInfo {
  workspace_id: string;
  path: string;
  branch: string;
  head_oid: string;
  is_main: boolean;
  is_zeroflow: boolean;
  flow_id: string | null;
  task_key: string | null;
  dirty_files_count: number;
  dirty_preview: string[];
  ahead_commits: number;
  has_conflict: boolean;
}

export interface WorktreeMergeOutcome {
  merged: boolean;
  target_branch: string;
  source_branch: string;
  conflict_files: string[];
  message: string;
}

export interface WatchdogHealthItem {
  workspace_id: string;
  workspace_name: string;
  flow_id: string;
  workflow_name: string;
  node_key: string;
  node_title: string;
  runtime_id: string;
  model_id: string | null;
  status: string;
  elapsed_secs: number;
  attempts: number;
  rework_count: number;
  autonomy_profile: AutonomyProfile | string;
}

// ============================================================================
// v4.0 M4: 时光机节点级分叉 / Run-to-Playbook / .zfw 多文件包编辑 / AI 编排副驾
// ============================================================================

export interface TimeTravelForkRequest {
  source_flow_id: string;
  from_node_key: string;
  new_flow_id?: string | null;
  override_agent?: string | null;
  override_runtime?: string | null;
  override_model?: string | null;
  override_prompt_brief?: string | null;
}

export interface TimeTravelForkOutcome {
  flow: FlowRecord;
  source_flow_id: string;
  from_node_key: string;
  copied_nodes: string[];
  reset_nodes: string[];
  copied_artifacts: number;
  git_checkpoint_ref: string | null;
}

export interface PackageFileEntry {
  rel_path: string;
  category: "workflow" | "manifest" | "agent" | "skill" | "template" | "config" | "other" | string;
  size_bytes: number;
  editable: boolean;
}

export interface PackageFileContent {
  id: string;
  version: string;
  rel_path: string;
  content: string;
  readonly: boolean;
}

export interface PlaybookExportRequest {
  new_id: string;
  new_name: string;
  new_version: string;
  description?: string;
  tags?: string[];
  include_runtime_patches?: boolean;
  publish_to_market?: boolean;
}

export interface PlaybookExportResult {
  workflow_yaml: string;
  node_count: number;
  edge_count: number;
  published_id: string | null;
  published_version: string | null;
}

export interface StudioCopilotRequest {
  instruction: string;
  current_yaml?: string | null;
  runtime_id?: string | null;
  model_id?: string | null;
  prefer_llm?: boolean;
}

export interface StudioCopilotResult {
  proposed_yaml: string;
  summary: string;
  engine_used: string;
  changes: string[];
  warnings: string[];
}

export interface StudioCopilotAttachment {
  name: string;
  mime_type: string;
  content_base64?: string | null;
  text_preview?: string | null;
  path?: string | null;
}

export interface StudioCopilotChatRequest {
  session_id: string;
  message: string;
  current_yaml?: string | null;
  runtime_id?: string | null;
  model_id?: string | null;
  reasoning_effort?: string | null;
  attachments?: StudioCopilotAttachment[];
  workflow_id?: string | null;
  workflow_name?: string | null;
  entry_key?: string | null;
  is_draft?: boolean;
}

export interface StudioCopilotDeltaPayload {
  session_id: string;
  role: string;
  runtime_id: string;
  model_id?: string | null;
  call_id?: string | null;
  tool_name?: string | null;
  tool_input?: string | null;
  is_error?: boolean | null;
  content: string;
}

/** 用户可控的跨运行时交接策略 */
export type HandoffStrategy = "auto" | "briefing" | "fresh";

export interface RuntimeSwitchMeta {
  from_runtime: string;
  from_model?: string | null;
  to_runtime: string;
  to_model?: string | null;
  reason: string;
  carried_context?: boolean;
  handoff_mode?:
    | "fresh_full"
    | "delta_resume"
    | "native_resume_fallback"
    | "briefing"
    | "fresh_empty"
    | string;
  turns_carried?: number;
  total_turns?: number;
  tool_evidence_count?: number;
  stale_files_count?: number;
  truncated?: boolean;
  snapshot_path?: string | null;
  intervening_runtimes?: string[];
  handoff_preview?: string | null;
}

export interface StudioCopilotChatResponse {
  session_id: string;
  reply_markdown: string;
  thinking?: string | null;
  thinking_duration_s?: number | null;
  tool_calls: unknown[];
  work_entries: unknown[];
  runtime_id: string;
  model_id?: string | null;
  duration_ms: number;
  interrupted: boolean;
  workspace_dir: string;
  proposed_yaml?: string | null;
  proposal_valid: boolean;
  proposal_error?: string | null;
  changes: string[];
  warnings: string[];
  engine_used: string;
  prompt_trace?: {
    user_prompt: string;
    user_prompt_bytes?: number;
  } | null;
  runtime_switch?: RuntimeSwitchMeta | null;
}

export interface StudioCopilotHistoryRecord {
  seq: number;
  user_message: string;
  assistant_reply: string;
  runtime_id: string;
  model_id?: string | null;
  created_at: string;
  thinking?: string | null;
  thinking_duration_s?: number | null;
  tool_calls: unknown[];
  work_entries: unknown[];
  duration_ms?: number | null;
  engine_used?: string | null;
  prompt_trace?: {
    user_prompt: string;
    user_prompt_bytes?: number;
  } | null;
  runtime_switch?: RuntimeSwitchMeta | null;
  proposed_yaml?: string | null;
  proposal_base_yaml?: string | null;
  proposal_valid: boolean;
  proposal_error?: string | null;
  changes: string[];
  warnings: string[];
}

export interface StudioCopilotActiveTurnSnapshot {
  user_message: string;
  runtime_id: string;
  model_id?: string | null;
  started_at_ms: number;
  thinking: string;
  content: string;
  tool_calls: unknown[];
  work_entries: unknown[];
}

export interface StudioCopilotProposalSnapshot {
  seq: number;
  proposed_yaml: string;
  base_yaml?: string | null;
  valid: boolean;
  error?: string | null;
  changes: string[];
  warnings: string[];
  engine_used: string;
}

export interface StudioCopilotApprovalEventPayload {
  session_id: string;
  approvals: ApprovalRecord[];
}

export interface StudioCopilotSessionSummary {
  session_id: string;
  title: string;
  title_custom: boolean;
  workflow_id?: string | null;
  workflow_name?: string | null;
  entry_key?: string | null;
  is_draft: boolean;
  created_at: string;
  updated_at: string;
  turn_count: number;
  last_runtime_id?: string | null;
  last_model_id?: string | null;
  has_proposal: boolean;
  busy: boolean;
}

export interface StudioCopilotSessionSnapshot {
  session_id?: string | null;
  workspace_dir: string;
  busy: boolean;
  runtime_id?: string | null;
  model_id?: string | null;
  turns: StudioCopilotHistoryRecord[];
  active_turn?: StudioCopilotActiveTurnSnapshot | null;
  latest_proposal?: StudioCopilotProposalSnapshot | null;
  pending_approvals?: ApprovalRecord[];
  meta?: StudioCopilotSessionSummary | null;
}

export interface FsFileContent {
  path: string;
  name: string;
  size_bytes: number;
  mime: string;
  encoding: "utf8" | "base64" | "unsupported" | string;
  content: string;
  truncated: boolean;
}

export interface FsSearchHit {
  name: string;
  rel_path: string;
  path: string;
  is_dir: boolean;
  size_bytes: number;
}

export interface PtyOpenResult {
  session_id: string;
  cwd: string;
  shell: string;
  already_existed: boolean;
  backlog_b64: string;
}

export interface PtyOutputEvent {
  session_id: string;
  data_b64: string;
  exited: boolean;
  exit_code: number | null;
}

export type IncidentCategory =
  | "harness_violation"
  | "protocol_mistake"
  | "loop_pathology"
  | "human_correction"
  | "env_or_runtime";

export interface IncidentRecord {
  incident_id: string;
  flow_id: string;
  workspace_id: string;
  workflow_id: string;
  node_key?: string | null;
  span_id?: string | null;
  artifact_key?: string | null;
  artifact_version?: number | null;
  category: IncidentCategory;
  code: string;
  severity: "low" | "medium" | "high" | "critical";
  summary: string;
  evidence_json: Record<string, unknown>;
  model_id?: string | null;
  template_version?: string | null;
  overlay_ids?: string[];
  created_at: string;
}

export type OverlayStatus = "shadow" | "canary" | "active" | "ineffective" | "rolled_back";

export interface EvolutionOverlayRecord {
  overlay_id: string;
  proposal_id: string;
  target_kind: string;
  target_ref: string;
  version: number;
  content_blob_hash: string;
  prev_blob_hash?: string | null;
  status: OverlayStatus;
  injected_count: number;
  target_metric_before?: string | null;
  target_metric_after?: string | null;
  activated_at?: string | null;
  updated_at: string;
}

export interface IncidentTopItem {
  category: string;
  code: string;
  count: number;
}

export interface GroupAuditMetric {
  key: string;
  incidents_count: number;
  artifact_versions_count: number;
  avg_revisions: number;
}

export interface FleetAuditReport {
  flows_count: number;
  nodes_total: number;
  node_first_pass_rate: number;
  artifacts_total: number;
  artifact_first_pass_rate: number;
  avg_artifact_versions: number;
  total_incidents: number;
  top_incidents: IncidentTopItem[];
  by_model: GroupAuditMetric[];
  by_template_version: GroupAuditMetric[];
  active_overlays_count: number;
  ineffective_overlays_count: number;
}

export interface FleetAuditBundle {
  report: FleetAuditReport;
  recent_incidents: IncidentRecord[];
  overlays: EvolutionOverlayRecord[];
}

export interface EvalCaseRecord {
  case_id: string;
  source_incident_id?: string | null;
  source_artifact_key?: string | null;
  workflow_id: string;
  node_id: string;
  title: string;
  input_blob_hash: string;
  expected_blob_hash?: string | null;
  assertions: Record<string, unknown>;
  active: boolean;
  created_at: string;
}

export interface EvalCaseOutcome {
  case_id: string;
  title: string;
  baseline_passed: boolean;
  candidate_passed: boolean;
  detail: string;
}

export interface EvalSuiteReport {
  total_cases: number;
  baseline_passed: number;
  candidate_passed: number;
  fixed_cases: string[];
  regressed_cases: string[];
  candidate_overlay_id?: string | null;
  cases: EvalCaseOutcome[];
}

export interface PromptTemplateItem {
  key: string;
  rel_path: string;
  source: "builtin" | "user_override" | "evolution_overlay" | string;
  template_version: string;
  active_content: string;
  builtin_content: string;
  has_user_override: boolean;
  has_evolution_override: boolean;
}

export interface RsiProposalRecord {
  proposal_id: string;
  flow_id: string;
  workflow_id: string;
  dimension: string;
  patch_target: string;
  target_ref: string;
  root_cause: string;
  title: string;
  diagnosis: string;
  proposed_patch: string;
  expected_gain: string;
  regression_risk?: string | null;
  evidence_citations: string[];
  critic_verdict: string;
  critic_notes?: string | null;
  eval_status: string;
  status: string;
  created_at: string;
  updated_at: string;
}

export interface FlowReplayReport {
  flow_id: string;
  workflow_id: string;
  events_replayed: number;
  verified_blobs: number;
  missing_blobs: string[];
  incidents_count: number;
  final_status_expected: string;
  final_status_replayed: string;
  divergences: string[];
  passed: boolean;
}

// ============================================================================
// v8.0 M2：zf daemon / Bot 可组合助手 / ActionItem / IM 通道与配对类型
// ============================================================================

export type AutonomyDecision = "allow" | "confirm" | "deny";
export type DmPolicy = "pairing" | "allowlist" | "open" | "disabled";
export type GroupAccessPolicy = "allowlist" | "open" | "disabled";
export type BotWorkflowBindingMode = "trigger" | "supervisor" | "optimizer";
export type ActionPriority = "p0" | "p1" | "p2" | "p3";
export type ActionItemStatus =
  | "open"
  | "in_progress"
  | "waiting_human"
  | "waiting_external"
  | "done"
  | "cancelled";

export interface DaemonStatusDto {
  running: boolean;
  pid?: number | null;
  protocol: number;
  version: string;
  data_dir: string;
  endpoint: string;
  started_at?: string | null;
  connected_clients: number;
  bot_count: number;
  enabled_bot_count: number;
  os: string;
  arch: string;
  uptime_secs?: number;
  active_flows?: number;
  active_ptys?: number;
  binary_path?: string | null;
  has_prev_backup?: boolean;
  remote_listener?: RemoteAccessStatus | null;
}

export interface BotSummaryRecord {
  id: string;
  name: string;
  description: string;
  avatar?: string | null;
  enabled: boolean;
  tags: string[];
  runtime_id?: string | null;
  model?: string | null;
  config_path: string;
  config_hash: string;
  created_at: string;
  updated_at: string;
}

export interface BotWorkflowBindingConfig {
  id: string;
  workflow_id: string;
  mode: BotWorkflowBindingMode;
  workspace_id?: string | null;
  description: string;
  events: string[];
  schedule?: string | null;
  notify_target?: string | null;
  auto_create_room: boolean;
  enabled: boolean;
}

export interface BotChannelBindingConfig {
  account_id: string;
  dm_policy: DmPolicy;
  group_policy: GroupAccessPolicy;
  require_mention_in_group: boolean;
  ignore_mention_all: boolean;
  allowed_chats: string[];
  allowed_users: string[];
  is_primary: boolean;
}

export interface BotHeartbeatConfig {
  enabled: boolean;
  interval_secs: number;
  checklist_file: string;
  silence_token: string;
  max_daily_nudges: number;
}

export interface BotWorkModeConfig {
  reactive: boolean;
  quiet_hours: string[];
  response_style?: string | null;
  memory_write_policy: "trusted_only" | "manual_confirm" | "open";
  heartbeat: BotHeartbeatConfig;
  event_triggers: Array<{
    id: string;
    source: string;
    events: string[];
    action_prompt: string;
    cooldown_secs: number;
    enabled: boolean;
  }>;
  routines: Array<{
    id: string;
    cron: string;
    timezone: string;
    prompt: string;
    deliver_to: string[];
    profile?: string | null;
    enabled: boolean;
  }>;
}

export interface BotExecutionConfig {
  runtime_id?: string | null;
  model?: string | null;
  reasoning_effort?: string | null;
  fallback_runtimes: string[];
  working_dir_mode: string;
  max_concurrent_runs: number;
  profiles: Record<
    string,
    {
      runtime_id?: string | null;
      model?: string | null;
      reasoning_effort?: string | null;
    }
  >;
}

export interface BotAutonomyConfig {
  read_state: AutonomyDecision;
  write_memory: AutonomyDecision;
  manage_action_items: AutonomyDecision;
  start_plain_chat: AutonomyDecision;
  start_workflow: AutonomyDecision;
  steer_workflow: AutonomyDecision;
  submit_approval: AutonomyDecision;
  propose_workflow_edit: AutonomyDecision;
  publish_workflow_edit: AutonomyDecision;
  create_room: AutonomyDecision;
  create_external_group: AutonomyDecision;
  send_external_message: AutonomyDecision;
  invite_external_member: AutonomyDecision;
  delegate_to_bot: AutonomyDecision;
  delete_resources: AutonomyDecision;
  custom: Record<string, AutonomyDecision>;
}

export interface BotTomlView {
  bot_id: string;
  path: string;
  content: string;
}

export interface BotRemoteConfig {
  default_target_host: string;
  allowed_hosts: string[];
}

export interface BotConfig {
  schema: string;
  id: string;
  name: string;
  description: string;
  avatar?: string | null;
  enabled: boolean;
  tags: string[];
  execution: BotExecutionConfig;
  work_mode: BotWorkModeConfig;
  scopes: {
    workspaces: string[];
    workflows: string[];
    allow_shell_in_bot_home: boolean;
    extra_skills: string[];
    extra_mcps: string[];
  };
  autonomy: BotAutonomyConfig;
  group_policy: {
    respond_when: string;
    topics: string[];
    allow_delegate_out: boolean;
    allow_delegate_in: boolean;
    max_bot_hops: number;
    allow_create_group: boolean;
  };
  /** 跨机远程调度权限配置（缺省默认仅允许本机 local）。 */
  remote?: BotRemoteConfig;
  workflow_bindings: BotWorkflowBindingConfig[];
  channel_bindings: BotChannelBindingConfig[];
}

export interface BotDetailView {
  config: BotConfig;
  bot_dir: string;
  config_path: string;
  memory_files: string[];
}

export interface CreateBotInput {
  id: string;
  name: string;
  description?: string;
  avatar?: string | null;
  tags?: string[];
  runtime_id?: string | null;
  model?: string | null;
  remote?: BotRemoteConfig;
  bot_toml_override?: string | null;
}

export interface UpdateBotModeInput {
  reactive?: boolean | null;
  heartbeat_enabled?: boolean | null;
  heartbeat_interval_secs?: number | null;
  quiet_hours?: string[] | null;
  response_style?: string | null;
}

export interface BotTurnResponse {
  bot_id: string;
  session_scope: string;
  runtime_id: string;
  model: string;
  reply: string;
  runtime_session_id?: string | null;
}

export interface BotMessageRecord {
  id: number;
  bot_id: string;
  session_scope: string;
  role: string;
  runtime_id?: string | null;
  model_id?: string | null;
  content: string;
  metadata_json: string;
  created_at: string;
}

export interface BotSessionScopeSummary {
  session_scope: string;
  scope_kind: "desktop" | "dm" | "group" | "thread" | "room" | "routine" | "other";
  channel_kind?: string | null;
  external_target_id?: string | null;
  message_count: number;
  last_message_at: string;
  display_name?: string | null;
}

export interface HeartbeatRunResult {
  bot_id: string;
  silent: boolean;
  silence_token: string;
  output: string;
  runtime_id: string;
  model: string;
}

export interface ActionItemRecord {
  id: string;
  title: string;
  description: string;
  priority: ActionPriority;
  status: ActionItemStatus;
  owner_kind: string;
  owner_ref: string;
  creator_bot_id?: string | null;
  source: string;
  linked_workspace_id?: string | null;
  linked_flow_id?: string | null;
  linked_room_id?: string | null;
  linked_external_chat_id?: string | null;
  due_at?: string | null;
  next_followup_at?: string | null;
  last_nudged_at?: string | null;
  created_at: string;
  updated_at: string;
}

export interface CreateActionItemInput {
  title: string;
  description?: string;
  priority?: ActionPriority;
  owner_kind?: string;
  owner_ref?: string;
  creator_bot_id?: string | null;
  source?: string;
  linked_flow_id?: string | null;
  linked_room_id?: string | null;
  due_at?: string | null;
}

export interface ChannelRegionOption {
  value: string;
  label: string;
}

export interface ChannelPluginInfo {
  plugin_id: string;
  kind: string;
  display_name: string;
  description: string;
  loaded: boolean;
  state: string;
  app_id_label: string;
  app_id_placeholder: string;
  secret_label: string;
  secret_placeholder: string;
  regions: ChannelRegionOption[];
}

export interface ChannelAccountRecord {
  id: string;
  kind: string;
  display_name: string;
  region: string;
  transport: string;
  app_id: string;
  secret_ref: string;
  bot_external_id?: string | null;
  enabled: boolean;
  status: string;
  last_error?: string | null;
  updated_at: string;
  /** 当前独占绑定该全局 IM 账号的助手 ID（只读展示字段）。 */
  bound_bot_id?: string | null;
  /** 当前独占绑定该全局 IM 账号的助手名称（只读展示字段）。 */
  bound_bot_name?: string | null;
}

export interface ChannelContactRecord {
  account_id: string;
  external_user_id: string;
  external_chat_id: string;
  chat_kind: string;
  display_name: string;
  last_seen_at: string;
}

export interface UpsertChannelAccountInput {
  id: string;
  kind?: string;
  display_name: string;
  region?: string;
  transport?: string;
  app_id: string;
  /** 可选密钥引用（例如 `env:VAR_NAME` 或 `vault:<key>`）；留空时由 `app_secret` 加密托管或保留原有密钥。 */
  secret_ref?: string;
  /** 直接传入的明文密钥：写入后立即由 ZeroFlow 内置保险箱（AES-256-GCM）加密落盘，绝不明文落库。 */
  app_secret?: string | null;
  enabled?: boolean;
}

export interface ChannelPairingRecord {
  code: string;
  account_id: string;
  external_user_id: string;
  display_name: string;
  status: string;
  expires_at: string;
  created_at: string;
}

// ============================================================================
// v8.0 M3：CollaborationRoom 多 Bot 群聊与飞书真实拉群类型
// ============================================================================

export interface RoomBlackboard {
  goal: string;
  linked_workspace_id?: string | null;
  linked_flow_ids: string[];
  notes: string[];
}

export interface CollaborationRoomRecord {
  id: string;
  name: string;
  topic: string;
  blackboard: RoomBlackboard;
  primary_bot_id?: string | null;
  external_channel_kind?: string | null;
  external_account_id?: string | null;
  external_chat_id?: string | null;
  max_bot_hops: number;
  archived: boolean;
  created_at: string;
  /** 群聊头像：`mark:<id>`、`seal:<hex>` 或图片地址。 */
  avatar?: string | null;
}

export interface RoomMentionRef {
  kind: "human" | "bot" | string;
  id: string;
  display_name: string;
}

export interface RoomMessageReaction {
  emoji: string;
  actor_kind: "bot" | "human" | string;
  actor_id: string;
  actor_name: string;
  status: "working" | "done" | "error" | string;
  created_at: string;
}

export interface RoomStreamDeltaPayload {
  room_id: string;
  bot_id: string;
  bot_name?: string;
  reply_to_id?: string | null;
  phase: "started" | "thinking" | "tool" | "delta" | "done" | "error";
  delta?: string;
  status_text?: string;
  /** 进入新一轮工具调用时为 true，通知群聊流式气泡清空工具前过渡文本。 */
  reset_content?: boolean;
}

export interface RoomMemberRecord {
  room_id: string;
  member_kind: string;
  member_id: string;
  display_name?: string | null;
  external_id?: string | null;
  bound_account_id?: string | null;
  joined_at: string;
}

export interface RoomMessageRecord {
  id: string;
  room_id: string;
  sender_kind: string;
  sender_id: string;
  external_message_id?: string | null;
  reply_to_id?: string | null;
  hop_depth: number;
  content: string;
  mentions?: RoomMentionRef[];
  reactions?: RoomMessageReaction[];
  card_state_json?: string | null;
  created_at: string;
}

export interface RoomDetailView {
  room: CollaborationRoomRecord;
  members: RoomMemberRecord[];
  recent_messages: RoomMessageRecord[];
  active_actions: ActionItemRecord[];
}

export interface CreateRoomInput {
  name: string;
  topic?: string;
  goal?: string;
  bot_ids: string[];
  member_ids?: string[];
  primary_bot_id?: string | null;
  linked_workspace_id?: string | null;
  linked_flow_id?: string | null;
  external_account_id?: string | null;
  max_bot_hops?: number | null;
  avatar?: string | null;
  /** 可选 Bot 成员显示名映射（用于远端主机成员首次入群时保留友好名）。 */
  bot_display_names?: Record<string, string>;
}

export interface RoomSendResult {
  posted: RoomMessageRecord;
  bot_replies: RoomMessageRecord[];
}

export interface RoomDelegateResult {
  room_id: string;
  from_bot_id: string;
  target_bot_id: string;
  hop_depth: number;
  reply_message: RoomMessageRecord;
}

// ============================================================================
// v8.0 M4：工作流优化闭环报告与 Bot 审计日志类型
// ============================================================================

export interface WorkflowOptimizationReportDto {
  bot_id: string;
  workflow_id: string;
  audit_first_pass_rate: number;
  audit_total_runs: number;
  top_incident_count: number;
  open_rsi_proposals: number;
  summary: string;
  engine_used: string;
  changes: string[];
  warnings: string[];
  validation_ok: boolean;
  validation_errors: string[];
  proposed_yaml: string;
}

export interface BotAuditLogRecord {
  id: string;
  bot_id: string;
  action: string;
  risk_level: "l0" | "l1" | "l2" | "l3";
  decision: string;
  target_ref?: string | null;
  payload_summary: string;
  created_at: string;
}

export interface DaemonServiceInstallDto {
  platform: string;
  service_name: string;
  config_path: string;
  installed: boolean;
  dry_run: boolean;
  message: string;
  rendered_config?: string | null;
}

// ============================================================================
// 多机 SSH / WSL / TLS 1.3 配对与统一联邦调度类型（严格对齐 Rust DTO）
// ============================================================================

/** 本机宿主固定标识（与 zf_remote::model::LOCAL_HOST_ID 对齐）。 */
export const LOCAL_HOST_ID = "local" as const;

/** 主机唯一标识（如 `local`、`ssh:prod-dev`、`wsl:Ubuntu-24.04`、`pair:<instance_id>`）。 */
export type HostId = string;

/** 主机接入类型（与 zf_remote::model::HostKind 对齐）。 */
export type HostKind = "local" | "ssh" | "wsl" | "paired";

/** 端口转发规则（持久化于 HostRecord.port_forwards）。 */
export interface PortForwardRule {
  id: string;
  remote_port: number;
  local_port: number;
  label?: string | null;
  auto_restore: boolean;
  created_at?: string | null;
}

/** 活跃端口转发通道运行状态（与 zf_remote::model::PortForwardStatus 对齐）。 */
export type PortForwardStatus = "pending" | "active" | "reconnecting" | "stopped" | "error";

/** 端口转发底层承载通道类型（与 zf_remote::tunnel::TunnelVia 对齐）。 */
export type TunnelVia = "ssh_control_master" | "ssh_process" | "wss";

/** 活跃端口转发视图（与 zf_remote::tunnel::ActiveForwardDto 对齐）。 */
export interface ActiveForward {
  rule_id: string;
  host_id: HostId;
  remote_host: string;
  remote_port: number;
  local_port: number;
  status: PortForwardStatus;
  error?: string | null;
  auto_restore: boolean;
  via: TunnelVia;
}

/** 统一持久化于 ~/.zeroflow/hosts.json 的主机记录（严禁保存明文设备令牌）。 */
export interface HostRecord {
  id: HostId;
  kind: HostKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  pair_instance_id?: string | null;
  pair_spki_sha256?: string | null;
  pair_device_id?: string | null;
  pair_addrs: string[];
  pair_url?: string | null;
  last_reachable_addr?: string | null;
  credential_ref?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
  port_forwards: PortForwardRule[];
  last_connected_at?: string | null;
  created_at: string;
  updated_at: string;
}

/** 保存或更新 SSH / WSL 主机配置时的入参（与 zf_remote::model::HostConfigInput 对齐）。 */
export interface HostConfigInput {
  id?: string | null;
  kind: HostKind;
  name: string;
  ssh_host?: string | null;
  ssh_user?: string | null;
  ssh_port?: number | null;
  ssh_identity_file?: string | null;
  ssh_proxy_jump?: string | null;
  ssh_extra_args?: string[];
  wsl_distro?: string | null;
  wsl_user?: string | null;
  remote_binary_path?: string | null;
  local_server_binary?: string | null;
  remote_data_dir?: string | null;
  default_workspace_path?: string | null;
  bootstrap_command?: string | null;
  /** 为 undefined/null 时保留既有端口转发规则，为数组时整体替换。 */
  port_forwards?: PortForwardRule[] | null;
}

/** 远程主机连接状态机阶段（与 zf_remote::model::HostConnectionPhase 对齐）。 */
export type HostConnectionPhase =
  | "disconnected"
  | "connecting"
  | "probing"
  | "deploying"
  | "attaching"
  | "connected"
  | "reconnecting"
  | "error";

/** 单台主机的实时连接状态快照（与 zf_remote::model::HostStatusSnapshot 对齐）。 */
export interface HostStatusSnapshot {
  host_id: HostId;
  phase: HostConnectionPhase;
  message: string;
  error_code?: string | null;
  recoverable: boolean;
  attempt: number;
  next_retry_ms?: number | null;
  detected_os?: string | null;
  detected_arch?: string | null;
  checked_paths: string[];
  expected_local_binary_path?: string | null;
  remote_binary_used?: string | null;
  remote_has_cargo: boolean;
  remote_has_curl: boolean;
  can_auto_install_rust: boolean;
  upgrade_available: boolean;
  remote_protocol?: number | null;
  remote_version?: string | null;
  host_info?: HostInfo | null;
  daemon_status?: DaemonStatusDto | null;
  logs: string[];
  updated_at?: string | null;
}

/** 主机管理面板所需的完整主机清单与发现结果（与 zf_remote::model::HostInventoryDto 对齐）。 */
export interface HostInventory {
  hosts: HostRecord[];
  statuses: HostStatusSnapshot[];
  ssh_config_hosts: SshConfigHost[];
  wsl_distros: WslDistroInfo[];
  wsl_supported: boolean;
  local_remote_bins_dir: string;
}

/** 守护进程运维动作。 */
export type DaemonAction = "status" | "logs" | "restart" | "stop";

/** 守护进程日志尾部快照（与 zf_workbench::daemon::DaemonLogsDto 对齐）。 */
export interface DaemonLogsDto {
  log_path: string;
  lines: string[];
  truncated: boolean;
}

/** 允许接入被控端 WSS 监听器的来源网段策略（与 zf_workbench::remote_listener::AccessScope 对齐）。 */
export type AccessScope = "loopback_only" | "private_and_tailscale" | "allow_public";

/** 被控端远程访问增量配置入参（与 RemoteAccessConfigureInput 对齐，严禁附加未知字段）。 */
export interface RemoteAccessConfigureInput {
  enabled?: boolean;
  bind_addr?: string;
  port?: number;
  access_scope?: AccessScope;
  advertised_url?: string | null;
  host_name?: string;
}

/** 被控端远程访问监听状态快照（与 RemoteAccessStatusDto 对齐）。 */
export interface RemoteAccessStatus {
  enabled: boolean;
  listening: boolean;
  bind_addr: string;
  port: number;
  active_port?: number | null;
  access_scope: AccessScope;
  advertised_url?: string | null;
  host_name: string;
  instance_id: string;
  spki_sha256?: string | null;
  addresses: string[];
  paired_device_count: number;
  online_device_count: number;
  active_pairing_expires_at?: string | null;
  last_error?: string | null;
}

/** 一次性配对会话视图（与 PairingSessionDto 对齐）。 */
export interface PairingSession {
  uri: string;
  short_code: string;
  spki_sha256: string;
  expires_at: string;
  addresses: string[];
}

/** 已配对控制端设备视图（与 PairedDeviceDto 对齐）。 */
export interface PairedDevice {
  device_id: string;
  device_name: string;
  client_os: string;
  client_arch: string;
  paired_at: string;
  last_seen_at?: string | null;
  online: boolean;
  revoked_at?: string | null;
}

/** 活跃监听 TCP 端口描述（与 zf_workbench::ports::ListeningPortDto 对齐）。 */
export interface ListeningPort {
  port: number;
  bind_addr: string;
  pid?: number | null;
  process_name?: string | null;
  command_preview?: string | null;
  cwd?: string | null;
  workspace_id?: string | null;
  protocol_hint: string;
}

/** 后端登记的 PTY 终端会话摘要（与 zf_workbench::terminal::PtySessionSummaryDto 对齐）。 */
export interface PtySessionSummary {
  session_id: string;
  cwd: string;
  shell: string;
  alive: boolean;
}

/** 联邦跨机聚合条目包装（与 commands::HostTagged<T> 对齐）。 */
export interface HostTagged<T> {
  host_id: HostId;
  item: T;
}

/** 联邦跨机聚合单机失败项（与 commands::HostErrorItem 对齐）。 */
export interface HostErrorItem {
  host_id: HostId;
  error: string;
}

/** 联邦跨机聚合统一返回结构（与 commands::FederatedResult<T> 对齐）。 */
export interface FederatedResult<T> {
  items: HostTagged<T>[];
  host_errors: HostErrorItem[];
}

/** 跨主机统一事件信封（与 zf_remote::manager::HostEventEnvelope 对齐）。 */
export interface HostEventEnvelope<TPayload = unknown> {
  host_id: HostId;
  event: string;
  payload: TPayload;
}

/** 主机连接状态变更事件载体（与 HostStatusEvent 平铺结构对齐）。 */
export type HostStatusEvent = HostStatusSnapshot;

/** 跨机配置复制类型。 */
export type CopyConfigKind = "mcp" | "skills" | "prompts" | "plugin_config";

/** 跨机配置复制结果（与 commands::copy_host_config_inner 返回对齐）。 */
export interface CopyConfigResult {
  ok: boolean;
  from_host_id: HostId;
  to_host_id: HostId;
  kind: CopyConfigKind | string;
  copied_count: number;
  copied_ids: string[];
  skipped_secret_fields: string[];
  skipped_items: string[];
  errors: string[];
  skipped_secrets_notice: string;
}

/** 远端 `zf` 原子升级返回结果。 */
export interface RemoteUpgradeResult {
  ok: boolean;
  host_id: HostId;
  deployed_path: string;
  remote_version?: string | null;
  remote_protocol?: number | null;
  daemon_status?: DaemonStatusDto | null;
  rolled_back: boolean;
}

/** 远端 `zf` 原子回滚返回结果。 */
export interface RemoteRollbackResult {
  ok: boolean;
  host_id: HostId;
  restored_path: string;
  remote_version?: string | null;
  remote_protocol?: number | null;
  daemon_status?: DaemonStatusDto | null;
}

/** 远程连接与配对常见结构化错误码哨兵。 */
export const HOST_ERROR_CODES = {
  HOST_OFFLINE: "HOST_OFFLINE",
  PROTOCOL_MISMATCH: "PROTOCOL_MISMATCH",
  SERVER_BINARY_MISSING: "SERVER_BINARY_MISSING",
  DEPLOY_FAILED: "DEPLOY_FAILED",
  BOOTSTRAP_FAILED: "BOOTSTRAP_FAILED",
  CONFIRM_ACTIVE_FLOWS: "CONFIRM_ACTIVE_FLOWS",
  UNREACHABLE: "UNREACHABLE",
  HANDSHAKE_TIMEOUT: "HANDSHAKE_TIMEOUT",
  HANDSHAKE_FAILED: "HANDSHAKE_FAILED",
  HEARTBEAT_TIMEOUT: "HEARTBEAT_TIMEOUT",
  CONNECTION_CLOSED: "CONNECTION_CLOSED",
  SPKI_MISMATCH: "SPKI_MISMATCH",
  TOKEN_REVOKED: "TOKEN_REVOKED",
  AUTH_FAILED: "AUTH_FAILED",
  INSTANCE_MISMATCH: "INSTANCE_MISMATCH",
  PORT_FORWARD_DENIED: "PORT_FORWARD_DENIED",
} as const;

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
  default_runtime: string;
  default_model?: string | null;
  default_reasoning_effort?: string | null;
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

export interface ArtifactVersionRecord {
  flow_id: string;
  artifact_key: string;
  version: number;
  node_key: string;
  name: string;
  artifact_type: "markdown" | "code" | "binary";
  relative_path: string;
  blake3: string;
  size_bytes: number;
  mime: string;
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

export type ApprovalKind = "question" | "permission" | "plan_gate" | "artifact_review";
export type ApprovalStatus = "pending" | "resolved" | "cancelled";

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
}

export type ApprovalPayload =
  | {
      kind: "question";
      title: string;
      prompt: string;
      fields: QuestionField[];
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
    }
  | {
      kind: "artifact_review";
      title: string;
      artifact_key: string;
      artifact_type: "markdown" | "code" | "binary";
      patchset_version: number;
      compare_from_version: number | null;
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
  | { verdict: "answered"; answers: Record<string, unknown> }
  | { verdict: "dismissed"; reason?: string }
  | { verdict: "allow_once" }
  | { verdict: "allow_for_node" }
  | { verdict: "allow_for_flow" }
  | { verdict: "deny"; reason: string }
  | { verdict: "approve"; summary?: string }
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

export interface RuntimeInfo {
  id: string;
  display_name: string;
  cli_version: string | null;
  binary_path: string | null;
  online: boolean;
  authenticated: boolean;
  account_label: string | null;
  status_message: string | null;
  capabilities: {
    supports_resume: boolean;
    supports_tool_blacklist: boolean;
    supports_hooks: boolean;
    supports_mcp: boolean;
    supports_reasoning_effort: boolean;
    supports_compact?: boolean;
  };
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
  category: string;
  description: string;
  interfaces: string[];
  attributes: Record<string, string>;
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
}

export interface AgentProfile {
  id: string;
  name: string;
  description: string;
  role_kind: "orchestrator" | "executor" | string;
  source: "builtin" | "custom" | string;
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

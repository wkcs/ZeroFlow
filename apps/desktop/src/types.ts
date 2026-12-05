export interface WorkspaceRecord {
  id: string;
  name: string;
  root_path: string;
  default_runtime: string;
  max_concurrency: number;
  created_at: string;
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

export interface NodeRecord {
  flow_id: string;
  node_key: string;
  parent_node_key: string | null;
  node_id: string;
  title: string;
  dir_rel_path: string;
  mode: string;
  status: string;
  depends_on: string[];
  agent_id: string | null;
  runtime_id: string | null;
  model_id: string | null;
  attempts: number;
  rework_count: number;
  human_turns: number;
  started_at: string | null;
  finished_at: string | null;
}

export interface StepRecord {
  flow_id: string;
  node_key: string;
  step_key: string;
  step_id: string;
  title: string;
  dir_rel_path: string;
  status: string;
  depends_on: string[];
  agent_id: string | null;
  runtime_id: string | null;
  model_id: string | null;
  resume_session_id: string | null;
  attempts: number;
  rework_count: number;
  human_turns: number;
  started_at: string | null;
  finished_at: string | null;
}

export interface ArtifactVersionRecord {
  flow_id: string;
  artifact_key: string;
  version: number;
  node_key: string;
  step_key: string | null;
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
  | { verdict: "allow_for_step" }
  | { verdict: "allow_for_flow" }
  | { verdict: "deny"; reason: string }
  | { verdict: "approve"; summary?: string }
  | { verdict: "request_changes"; summary: string; comments: DraftInlineComment[] }
  | { verdict: "comment"; summary: string; comments: DraftInlineComment[] };

export interface ApprovalRecord {
  approval_id: string;
  flow_id: string;
  node_key: string;
  step_key: string | null;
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
  step_key: string | null;
  attempt: number;
  role: string;
  runtime_id: string | null;
  model_id: string | null;
  content: string;
  metadata_json: string;
  created_at: string;
}

export interface FlowDetail {
  flow: FlowRecord;
  nodes: NodeRecord[];
  steps: StepRecord[];
  artifacts: ArtifactVersionRecord[];
  approvals: ApprovalRecord[];
  readme_md: string;
  resume_md: string;
}

export interface RuntimeInfo {
  id: string;
  display_name: string;
  cli_version: string | null;
  authenticated: boolean;
  status_message: string | null;
  capabilities: {
    supports_resume: boolean;
    supports_tool_blacklist: boolean;
    supports_hooks: boolean;
    supports_mcp: boolean;
  };
  models: Array<{
    id: string;
    display_name: string;
    context_window: number;
  }>;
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

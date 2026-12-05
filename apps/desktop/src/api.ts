import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  ApprovalRecord,
  ApprovalVerdict,
  ArtifactVersionRecord,
  FlowDetail,
  FlowRecord,
  InlineCommentThread,
  MarketEntry,
  NodeRecord,
  RuntimeInfo,
  StepRecord,
  TranscriptItemRecord,
  WorkflowValidationResult,
  WorkspaceRecord,
} from "./types";

export function isTauriEnv(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function subscribeTauriEvent<T>(
  event: string,
  handler: (payload: T) => void
): Promise<UnlistenFn> {
  if (!isTauriEnv()) {
    return () => {};
  }
  return listen<T>(event, (ev) => handler(ev.payload));
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriEnv()) {
    throw new Error("当前运行在纯浏览器预览模式下，请通过 Tauri 桌面容器启动 ZeroFlow。");
  }
  return invoke<T>(cmd, args);
}

export const api = {
  listWorkspaces: () => call<WorkspaceRecord[]>("list_workspaces"),
  registerWorkspace: (name: string, rootPath: string) =>
    call<WorkspaceRecord>("register_workspace", { name, rootPath }),

  listFlows: (workspaceId: string) => call<FlowRecord[]>("list_flows", { workspaceId }),
  startFlow: (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string
  ) => call<FlowRecord>("start_flow", { workspaceId, workflowYaml, inputs, flowId }),
  getFlowDetail: (workspaceId: string, flowId: string) =>
    call<FlowDetail>("get_flow_detail", { workspaceId, flowId }),
  dispatchNode: (workspaceId: string, flowId: string, nodeKey: string) =>
    call<NodeRecord>("dispatch_node", { workspaceId, flowId, nodeKey }),
  dispatchStep: (workspaceId: string, flowId: string, stepKey: string) =>
    call<StepRecord>("dispatch_step", { workspaceId, flowId, stepKey }),
  expandDynamicNode: (workspaceId: string, flowId: string, containerKey: string) =>
    call<NodeRecord>("expand_dynamic_node", { workspaceId, flowId, containerKey }),
  executeNodeWithRuntime: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    brief: string,
    runtimeOverride?: string
  ) =>
    call<{ session_id: string | null; final_summary: string | null }>(
      "execute_node_with_runtime",
      { workspaceId, flowId, nodeKey, brief, runtimeOverride }
    ),
  executeStepWithRuntime: (
    workspaceId: string,
    flowId: string,
    stepKey: string,
    brief: string,
    runtimeOverride?: string
  ) =>
    call<{ session_id: string | null; final_summary: string | null }>(
      "execute_step_with_runtime",
      { workspaceId, flowId, stepKey, brief, runtimeOverride }
    ),
  triggerRework: (workspaceId: string, flowId: string, targetNodeKey: string, reason: string) =>
    call<NodeRecord>("trigger_rework", { workspaceId, flowId, targetNodeKey, reason }),
  recoverFlow: (workspaceId: string, flowId: string) =>
    call<{ flow_id: string; interrupted_steps: string[]; pending_approvals: string[] }>(
      "recover_flow",
      { workspaceId, flowId }
    ),

  chatOrchestrator: (workspaceId: string, flowId: string, message: string) =>
    call<TranscriptItemRecord>("chat_orchestrator", { workspaceId, flowId, message }),
  listTranscripts: (
    flowId: string,
    channel?: string,
    nodeKey?: string,
    stepKey?: string
  ) => call<TranscriptItemRecord[]>("list_transcripts", { flowId, channel, nodeKey, stepKey }),

  listArtifacts: (flowId: string) => call<ArtifactVersionRecord[]>("list_artifacts", { flowId }),
  getArtifactDiff: (
    workspaceId: string,
    flowId: string,
    artifactKey: string,
    fromVersion?: number,
    toVersion?: number
  ) =>
    call<string>("get_artifact_diff", {
      workspaceId,
      flowId,
      artifactKey,
      fromVersion,
      toVersion,
    }),
  getArtifactContent: (workspaceId: string, flowId: string, artifactKey: string, version?: number) =>
    call<string>("get_artifact_content", { workspaceId, flowId, artifactKey, version }),

  listApprovals: (flowId?: string) => call<ApprovalRecord[]>("list_approvals", { flowId }),
  submitApproval: (
    workspaceId: string,
    approvalId: string,
    verdict: ApprovalVerdict
  ) => call<ApprovalRecord>("submit_approval", { workspaceId, approvalId, verdict }),
  listReviewThreads: (flowId: string, artifactKey?: string) =>
    call<InlineCommentThread[]>("list_review_threads", { flowId, artifactKey }),
  resolveReviewThread: (workspaceId: string, flowId: string, threadId: string) =>
    call<InlineCommentThread>("resolve_review_thread", { workspaceId, flowId, threadId }),

  validateWorkflowYaml: (yaml: string) =>
    call<WorkflowValidationResult>("validate_workflow_yaml", { yaml }),
  marketSearch: (query: string) => call<MarketEntry[]>("market_search", { query }),
  marketGetYaml: (id: string, version?: string) =>
    call<string>("market_get_yaml", { id, version }),
  marketGetLayout: (id: string, version?: string) =>
    call<string | null>("market_get_layout", { id, version }),
  marketPublishFromYaml: (
    id: string,
    name: string,
    version: string,
    description: string,
    tags: string[],
    workflowYaml: string,
    layoutJson?: string
  ) =>
    call<MarketEntry>("market_publish_from_yaml", {
      id,
      name,
      version,
      description,
      tags,
      workflowYaml,
      layoutJson,
    }),

  probeRuntimes: () => call<RuntimeInfo[]>("probe_runtimes"),
};

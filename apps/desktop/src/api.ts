import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { mockBackend } from "./preview/mockBackend";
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
  listWorkspaces: () =>
    isTauriEnv() ? call<WorkspaceRecord[]>("list_workspaces") : mockBackend.listWorkspaces(),
  registerWorkspace: (name: string, rootPath: string) =>
    isTauriEnv()
      ? call<WorkspaceRecord>("register_workspace", { name, rootPath })
      : mockBackend.registerWorkspace(name, rootPath),

  listFlows: (workspaceId: string) =>
    isTauriEnv()
      ? call<FlowRecord[]>("list_flows", { workspaceId })
      : mockBackend.listFlows(workspaceId),
  startFlow: (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("start_flow", { workspaceId, workflowYaml, inputs, flowId })
      : mockBackend.startFlow(workspaceId, workflowYaml, inputs, flowId),
  getFlowDetail: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<FlowDetail>("get_flow_detail", { workspaceId, flowId })
      : mockBackend.getFlowDetail(workspaceId, flowId),
  dispatchNode: (workspaceId: string, flowId: string, nodeKey: string) =>
    isTauriEnv()
      ? call<NodeRecord>("dispatch_node", { workspaceId, flowId, nodeKey })
      : mockBackend.dispatchNode(workspaceId, flowId, nodeKey),
  dispatchStep: (workspaceId: string, flowId: string, stepKey: string) =>
    isTauriEnv()
      ? call<StepRecord>("dispatch_step", { workspaceId, flowId, stepKey })
      : mockBackend.dispatchStep(workspaceId, flowId, stepKey),
  expandDynamicNode: (workspaceId: string, flowId: string, containerKey: string) =>
    isTauriEnv()
      ? call<NodeRecord>("expand_dynamic_node", { workspaceId, flowId, containerKey })
      : mockBackend.expandDynamicNode(workspaceId, flowId, containerKey),
  executeNodeWithRuntime: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    brief: string,
    runtimeOverride?: string
  ) =>
    isTauriEnv()
      ? call<{ session_id: string | null; final_summary: string | null }>(
          "execute_node_with_runtime",
          { workspaceId, flowId, nodeKey, brief, runtimeOverride }
        )
      : mockBackend.executeNodeWithRuntime(workspaceId, flowId, nodeKey),
  executeStepWithRuntime: (
    workspaceId: string,
    flowId: string,
    stepKey: string,
    brief: string,
    runtimeOverride?: string
  ) =>
    isTauriEnv()
      ? call<{ session_id: string | null; final_summary: string | null }>(
          "execute_step_with_runtime",
          { workspaceId, flowId, stepKey, brief, runtimeOverride }
        )
      : mockBackend.executeStepWithRuntime(workspaceId, flowId, stepKey),
  triggerRework: (workspaceId: string, flowId: string, targetNodeKey: string, reason: string) =>
    isTauriEnv()
      ? call<NodeRecord>("trigger_rework", { workspaceId, flowId, targetNodeKey, reason })
      : mockBackend.triggerRework(workspaceId, flowId, targetNodeKey),
  recoverFlow: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<{ flow_id: string; interrupted_steps: string[]; pending_approvals: string[] }>(
          "recover_flow",
          { workspaceId, flowId }
        )
      : mockBackend.recoverFlow(workspaceId, flowId),

  chatOrchestrator: (workspaceId: string, flowId: string, message: string) =>
    isTauriEnv()
      ? call<TranscriptItemRecord>("chat_orchestrator", { workspaceId, flowId, message })
      : mockBackend.chatOrchestrator(workspaceId, flowId, message),
  listTranscripts: (
    flowId: string,
    channel?: string,
    nodeKey?: string,
    stepKey?: string
  ) =>
    isTauriEnv()
      ? call<TranscriptItemRecord[]>("list_transcripts", { flowId, channel, nodeKey, stepKey })
      : mockBackend.listTranscripts(flowId, channel, nodeKey),

  listArtifacts: (flowId: string) =>
    isTauriEnv()
      ? call<ArtifactVersionRecord[]>("list_artifacts", { flowId })
      : mockBackend.listArtifacts(flowId),
  getArtifactDiff: (
    workspaceId: string,
    flowId: string,
    artifactKey: string,
    fromVersion?: number,
    toVersion?: number
  ) =>
    isTauriEnv()
      ? call<string>("get_artifact_diff", {
          workspaceId,
          flowId,
          artifactKey,
          fromVersion,
          toVersion,
        })
      : mockBackend.getArtifactDiff(),
  getArtifactContent: (workspaceId: string, flowId: string, artifactKey: string, version?: number) =>
    isTauriEnv()
      ? call<string>("get_artifact_content", { workspaceId, flowId, artifactKey, version })
      : mockBackend.getArtifactContent(),

  listApprovals: (flowId?: string) =>
    isTauriEnv()
      ? call<ApprovalRecord[]>("list_approvals", { flowId })
      : mockBackend.listApprovals(flowId),
  submitApproval: (
    workspaceId: string,
    approvalId: string,
    verdict: ApprovalVerdict
  ) =>
    isTauriEnv()
      ? call<ApprovalRecord>("submit_approval", { workspaceId, approvalId, verdict })
      : mockBackend.submitApproval(workspaceId, approvalId, verdict),
  listReviewThreads: (flowId: string, artifactKey?: string) =>
    isTauriEnv()
      ? call<InlineCommentThread[]>("list_review_threads", { flowId, artifactKey })
      : mockBackend.listReviewThreads(flowId, artifactKey),
  resolveReviewThread: (workspaceId: string, flowId: string, threadId: string) =>
    isTauriEnv()
      ? call<InlineCommentThread>("resolve_review_thread", { workspaceId, flowId, threadId })
      : mockBackend.resolveReviewThread(workspaceId, flowId, threadId),

  validateWorkflowYaml: (yaml: string) =>
    isTauriEnv()
      ? call<WorkflowValidationResult>("validate_workflow_yaml", { yaml })
      : mockBackend.validateWorkflowYaml(yaml),
  marketSearch: (query: string) =>
    isTauriEnv() ? call<MarketEntry[]>("market_search", { query }) : mockBackend.marketSearch(query),
  marketGetYaml: (id: string, version?: string) =>
    isTauriEnv()
      ? call<string>("market_get_yaml", { id, version })
      : mockBackend.marketGetYaml(id),
  marketGetLayout: (id: string, version?: string) =>
    isTauriEnv()
      ? call<string | null>("market_get_layout", { id, version })
      : mockBackend.marketGetLayout(),
  marketPublishFromYaml: (
    id: string,
    name: string,
    version: string,
    description: string,
    tags: string[],
    workflowYaml: string,
    layoutJson?: string
  ) =>
    isTauriEnv()
      ? call<MarketEntry>("market_publish_from_yaml", {
          id,
          name,
          version,
          description,
          tags,
          workflowYaml,
          layoutJson,
        })
      : mockBackend.marketPublishFromYaml(id, name, version, description, tags, workflowYaml),

  probeRuntimes: () =>
    isTauriEnv() ? call<RuntimeInfo[]>("probe_runtimes") : mockBackend.probeRuntimes(),
};

import { invoke } from "@tauri-apps/api/core";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { mockBackend } from "./preview/mockBackend";
import { mockBotBackend } from "./preview/mockBotBackend";
import { mockHostBackend } from "./preview/mockHostBackend";
import {
  HOST_ERROR_CODES,
  LOCAL_HOST_ID,
  type ActiveForward,
  type AgentProfile,
  AgentProfileInput,
  AgentSessionRecord,
  ApprovalRecord,
  ApprovalVerdict,
  ApplyPluginBundleInput,
  ArtifactPreview,
  ArtifactVersionRecord,
  AssetMarketCatalog,
  AssetPluginExportResult,
  AssetPluginSummary,
  AssetTemplate,
  ActionItemRecord,
  ActionItemStatus,
  BundleApplyOutcome,
  BundleSwitchOutcome,
  BotAuditLogRecord,
  BotConfig,
  BotDetailView,
  BotSummaryRecord,
  BotTomlView,
  BotMessageRecord,
  BotSessionScopeSummary,
  BotTurnResponse,
  BotWorkflowBindingConfig,
  ChannelAccountRecord,
  ChannelContactRecord,
  ChannelPairingRecord,
  ChannelPluginInfo,
  CollaborationRoomRecord,
  CreateActionItemInput,
  CreateBotInput,
  CreateRoomInput,
  CopyConfigKind,
  CopyConfigResult,
  DaemonAction,
  DaemonLogsDto,
  DaemonServiceInstallDto,
  DaemonStatusDto,
  FederatedResult,
  HostConfigInput,
  HostEventEnvelope,
  HostId,
  HostInventory,
  HostRecord,
  HostStatusSnapshot,
  ListeningPort,
  PairedDevice,
  PairingSession,
  RemoteAccessConfigureInput,
  RemoteAccessStatus,
  RemoteRollbackResult,
  RemoteUpgradeResult,
  DmPolicy,
  GroupAccessPolicy,
  HeartbeatRunResult,
  RoomBlackboard,
  RoomDelegateResult,
  RoomDetailView,
  RoomMessageRecord,
  RoomSendResult,
  UpdateBotModeInput,
  UpsertChannelAccountInput,
  WorkflowOptimizationReportDto,
  AutonomyProfile,
  ChatAttachmentPreview,
  ChatAttachmentUpload,
  EffectiveNodeConfig,
  EffectiveNodeConfigInput,
  EvalCaseRecord,
  EvalSuiteReport,
  ExportCustomAssetPluginInput,
  ExportFormat,
  ExportPluginBundleInput,
  ExportPluginBundleResult,
  FleetAuditBundle,
  FlowDetail,
  FlowMetricsSummary,
  FlowOverview,
  FlowRecord,
  FlowReplayReport,
  FlowRuntimeOptionsResult,
  FlowRuntimeV3State,
  FsDirListing,
  FsFileContent,
  FsSearchHit,
  GraphPatchOutcome,
  GraphPatchTx,
  HandoffStrategy,
  ExecutePluginCommandInput,
  ExecutePluginCommandResult,
  HostInfo,
  IndexedCommand,
  IndexedUiSlot,
  IndexedWorkflowNode,
  InlineCommentThread,
  InstallPluginRequest,
  InstallPluginResponse,
  InvokePluginUiActionInput,
  InvokePluginUiActionResult,
  SavedBundleRecord,
  SwitchBundleProfileInput,
  MarketEntry,
  McpTestResult,
  MergedConfigPreview,
  ModelOptionPreferenceRecord,
  NodeOverrideInput,
  NodeRecord,
  NotificationChannel,
  NotificationChannelInput,
  NotificationTestResult,
  PackageFileContent,
  PackageFileEntry,
  PermissionReplyDecision,
  PlaybookExportRequest,
  PlaybookExportResult,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  PromptTemplateItem,
  QueueDeliveryMode,
  RemoteProbeResult,
  RenderPluginUiInput,
  ResiliencePolicy,
  RespondRuntimePermissionResult,
  RewindAction,
  RewindOrchestratorOutcome,
  RsiProposalRecord,
  RuntimeConfigInput,
  RuntimeCommandsResult,
  RuntimeInfo,
  RuntimeView,
  SavePluginConfigInput,
  SaveSharedSkillInput,
  SecurityPolicyStatus,
  SharedMcpInput,
  SharedMcpServer,
  SharedSkill,
  SharedTemplateInput,
  SideQuestionOutcome,
  SideQuestionTurn,
  StudioCopilotApprovalEventPayload,
  StudioCopilotChatRequest,
  StudioCopilotChatResponse,
  StudioCopilotDeltaPayload,
  StudioCopilotRequest,
  PtyOpenResult,
  StudioCopilotResult,
  StudioCopilotSessionSnapshot,
  StudioCopilotSessionSummary,
  SubagentRunRecord,
  TimeTravelForkOutcome,
  TimeTravelForkRequest,
  TranscriptItemRecord,
  TurnDiffRecord,
  UiSlotKind,
  UpdateFlowRuntimeOptionsInput,
  UsageSettings,
  UsageStatusPayload,
  UsageSummaryPayload,
  UsageSummaryQuery,
  BatchWorktreeRemoveItem,
  BatchWorktreeRemoveResult,
  SessionWorktreeLaunchOption,
  WatchdogHealthItem,
  WindowContext,
  WorktreeBranchAction,
  WorktreeCreateResult,
  WorktreeCreateSpec,
  WorktreeGlobalSettings,
  WorktreeInfo,
  WorktreeInspection,
  WorktreeMergeOutcome,
  WorktreeRecreateMode,
  WorktreeRemoveResult,
  WorktreeSetupState,
  WorkflowValidationResult,
  WorkspaceBranchSnapshot,
  WorkspaceConfigInput,
  WorkspaceRecord,
  WorkspaceWorktreeConfig,
} from "./types";

import { normalizeUpdateFlowRuntimeOptionsInput } from "./runtimeV3Types";
import { localPreviewRpcDelegate } from "./preview/localPreviewRpc";
import { createHostApi as buildHostApi } from "./hostApi";
export function isTauriEnv(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** 浏览器预览模式下派发模拟事件，使 `subscribeTauriEvent` 与桌面端保持一致。 */
export function emitMockTauriEvent(event: string, payload: unknown): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(new CustomEvent("zf:mock-event", { detail: { event, payload } }));
}

export async function subscribeTauriEvent<T>(
  event: string,
  handler: (payload: T) => void
): Promise<UnlistenFn> {
  if (!isTauriEnv()) {
    if (typeof window === "undefined") {
      return () => {};
    }
    const listener = (ev: Event) => {
      const detail = (ev as CustomEvent<{ event?: string; payload?: T }>).detail;
      if (detail?.event === event) {
        handler(detail.payload as T);
      }
    };
    window.addEventListener("zf:mock-event", listener);
    return () => {
      window.removeEventListener("zf:mock-event", listener);
    };
  }
  // 使用窗口级监听，严格隔离本地窗口与各个 SSH/WSL 远端窗口事件流
  return getCurrentWindow().listen<T>(event, (ev) => handler(ev.payload));
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  if (!isTauriEnv()) {
    throw new Error("当前运行在纯浏览器预览模式下，请通过 Tauri 桌面容器启动 ZeroFlow。");
  }
  return invoke<T>(cmd, args);
}

/** 订阅来自后端统一事件桥的 `zeroflow://host-event` 原始信封流。 */
export async function subscribeHostEventEnvelope<TPayload = unknown>(
  handler: (envelope: HostEventEnvelope<TPayload>) => void
): Promise<UnlistenFn> {
  return subscribeTauriEvent<HostEventEnvelope<TPayload>>("zeroflow://host-event", handler);
}

/**
 * 订阅指定子事件名的跨主机事件信封（支持 `"*"` 通配全部子事件）。
 * 组件内推荐优先使用 `stores/hostStore.ts` 中带单实例复用与同步解绑的 `subscribeHostEvent`。
 */
export async function subscribeHostEvent<TPayload = unknown>(
  event: string,
  handler: (envelope: HostEventEnvelope<TPayload>) => void
): Promise<UnlistenFn> {
  return subscribeHostEventEnvelope<TPayload>((envelope) => {
    if (event === "*" || envelope.event === event) {
      handler(envelope);
    }
  });
}

/**
 * 统一跨主机 JSON-RPC 网关：`hostId === "local"` 路由至本机，其余严格路由至对应在线远端。
 * 安全红线：绝不将空、离线或未知的 `hostId` 静默回退到 `"local"`。
 */
export async function hostRpc<T = unknown>(
  hostId: HostId,
  method: string,
  params: Record<string, unknown> = {}
): Promise<T> {
  const trimmedHostId = hostId.trim();
  if (!trimmedHostId) {
    throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 无效的 hostId`);
  }
  if (!isTauriEnv()) {
    return (await mockHostBackend.hostRpc(
      trimmedHostId,
      method,
      params,
      localPreviewRpcDelegate
    )) as T;
  }
  return call<T>("host_rpc", { hostId: trimmedHostId, method, params });
}

function preparePluginUiEntryImpl(assetUrl: string, hostId?: HostId): Promise<[id: string, proof: string]> {
  const resolvedHostId = (hostId ?? LOCAL_HOST_ID).trim();
  if (!resolvedHostId) {
    return Promise.reject(new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 无效的 hostId`));
  }
  return call<[id: string, proof: string]>("prepare_plugin_ui_entry", {
    assetUrl,
    hostId: resolvedHostId,
  });
}

/** 构造严格绑定到指定 `hostId` 的多机 RPC 客户端（内层参数统一 snake_case 对齐 protocol.rs）。 */
export function createHostApi(hostId: HostId) {
  return buildHostApi(hostId, hostRpc, preparePluginUiEntryImpl);
}

export type HostApiClient = ReturnType<typeof createHostApi>;

export const api = {
  /** 跨主机统一 JSON-RPC 入口（与 Rust `host_rpc` 命令 1:1 对齐）。 */
  hostRpc,
  /** 返回严格绑定至指定 `hostId` 的方法集合（严禁静默回退 `"local"`）。 */
  forHost: (hostId: HostId): HostApiClient => createHostApi(hostId),
  /** 多机连接、探测、升级回滚、守护进程运维、端口转发与跨机配置复制。 */
  hosts: {
    listInventory: () =>
      isTauriEnv()
        ? call<HostInventory>("hosts_list_inventory")
        : mockHostBackend.hostsListInventory(),
    saveSsh: (input: HostConfigInput) =>
      isTauriEnv()
        ? call<HostRecord>("hosts_save_ssh", { input })
        : mockHostBackend.hostsSaveSsh(input),
    pairAdd: (uri: string, nameOverride?: string | null) =>
      isTauriEnv()
        ? call<HostRecord>("hosts_pair_add", { uri, nameOverride: nameOverride ?? null })
        : mockHostBackend.hostsPairAdd(uri, nameOverride),
    delete: (hostId: HostId) =>
      isTauriEnv()
        ? call<void>("hosts_delete", { hostId })
        : mockHostBackend.hostsDelete(hostId),
    connect: (hostId: HostId) =>
      isTauriEnv()
        ? call<HostStatusSnapshot>("hosts_connect", { hostId })
        : mockHostBackend.hostsConnect(hostId),
    disconnect: (hostId: HostId) =>
      isTauriEnv()
        ? call<HostStatusSnapshot>("hosts_disconnect", { hostId })
        : mockHostBackend.hostsDisconnect(hostId),
    reconnectNow: (hostId: HostId) =>
      isTauriEnv()
        ? call<HostStatusSnapshot>("hosts_reconnect_now", { hostId })
        : mockHostBackend.hostsReconnectNow(hostId),
    testConnection: (input: HostConfigInput) =>
      isTauriEnv()
        ? call<RemoteProbeResult>("hosts_test_connection", { input })
        : mockHostBackend.hostsTestConnection(input),
    upgradeRemote: (hostId: HostId, opts?: { localBin?: string | null; force?: boolean }) =>
      isTauriEnv()
        ? call<RemoteUpgradeResult>("hosts_upgrade_remote", {
            hostId,
            localBin: opts?.localBin ?? null,
            force: opts?.force ?? false,
          })
        : mockHostBackend.hostsUpgradeRemote(hostId, opts?.localBin ?? null, Boolean(opts?.force)),
    rollbackRemote: (hostId: HostId) =>
      isTauriEnv()
        ? call<RemoteRollbackResult>("hosts_rollback_remote", { hostId })
        : mockHostBackend.hostsRollbackRemote(hostId),
    daemonAction: <T = DaemonStatusDto | DaemonLogsDto | Record<string, unknown>>(
      hostId: HostId,
      action: DaemonAction,
      opts?: { tailLines?: number | null; force?: boolean; binaryPath?: string | null }
    ) =>
      isTauriEnv()
        ? call<T>("hosts_daemon_action", {
            hostId,
            action,
            tailLines: opts?.tailLines ?? null,
            force: opts?.force ?? false,
            binaryPath: opts?.binaryPath ?? null,
          })
        : (mockHostBackend.hostsDaemonAction(hostId, action, opts) as Promise<T>),
    listPorts: (hostId: HostId) =>
      isTauriEnv()
        ? call<ListeningPort[]>("hosts_list_ports", { hostId })
        : mockHostBackend.hostsListPorts(hostId),
    forwardPort: (
      hostId: HostId,
      remotePort: number,
      opts?: { localPort?: number | null; autoRestore?: boolean }
    ) =>
      isTauriEnv()
        ? call<ActiveForward>("hosts_forward_port", {
            hostId,
            remotePort,
            localPort: opts?.localPort ?? null,
            autoRestore: opts?.autoRestore ?? true,
          })
        : mockHostBackend.hostsForwardPort(hostId, remotePort, opts),
    stopForward: (hostId: HostId, ruleId: string) =>
      isTauriEnv()
        ? call<void>("hosts_stop_forward", { hostId, ruleId })
        : mockHostBackend.hostsStopForward(hostId, ruleId),
    listPortForwards: (hostId?: HostId | null) =>
      isTauriEnv()
        ? call<ActiveForward[]>("hosts_list_port_forwards", { hostId: hostId ?? null })
        : mockHostBackend.hostsListPortForwards(hostId ?? null),
    copyConfig: (
      fromHostId: HostId,
      toHostId: HostId,
      kind: CopyConfigKind,
      ids?: string[] | null
    ) =>
      isTauriEnv()
        ? call<CopyConfigResult>("hosts_copy_config", {
            fromHostId,
            toHostId,
            kind,
            ids: ids ?? null,
          })
        : mockHostBackend.hostsCopyConfig(fromHostId, toHostId, kind, ids ?? null),
    drainPendingCliEvents: () =>
      isTauriEnv()
        ? call<HostEventEnvelope[]>("hosts_drain_pending_cli_events")
        : Promise.resolve([] as HostEventEnvelope[]),
  },
  /** 联邦跨机并发聚合查询（单机失败记录在 host_errors，不阻断其余主机）。 */
  federated: {
    listWorkspaces: async (): Promise<FederatedResult<WorkspaceRecord>> =>
      isTauriEnv()
        ? call<FederatedResult<WorkspaceRecord>>("federated_list_workspaces")
        : mockHostBackend.federatedListWorkspaces(await mockBackend.listWorkspaces()),
    listFlows: async (): Promise<FederatedResult<FlowOverview>> =>
      isTauriEnv()
        ? call<FederatedResult<FlowOverview>>("federated_list_flows")
        : mockHostBackend.federatedListFlows(await mockBackend.listAllFlowsOverview()),
    listApprovals: async (): Promise<FederatedResult<ApprovalRecord>> =>
      isTauriEnv()
        ? call<FederatedResult<ApprovalRecord>>("federated_list_approvals")
        : mockHostBackend.federatedListApprovals(await mockBackend.listApprovals()),
    listAssistants: async (): Promise<FederatedResult<BotSummaryRecord>> =>
      isTauriEnv()
        ? call<FederatedResult<BotSummaryRecord>>("federated_list_assistants")
        : mockHostBackend.federatedListAssistants(await mockBotBackend.listBots()),
    listWorktrees: async (): Promise<FederatedResult<WorktreeInfo>> => {
      if (isTauriEnv()) {
        return call<FederatedResult<WorktreeInfo>>("federated_list_worktrees");
      }
      const wsList = await mockBackend.listWorkspaces();
      const collected: WorktreeInfo[] = [];
      for (const ws of wsList) {
        const list = await mockBackend.listWorkspaceWorktrees(ws.id);
        collected.push(...list);
      }
      return mockHostBackend.federatedListWorktrees(collected);
    },
    watchdogHealth: async (): Promise<FederatedResult<WatchdogHealthItem>> =>
      isTauriEnv()
        ? call<FederatedResult<WatchdogHealthItem>>("federated_watchdog_health")
        : mockHostBackend.federatedWatchdogHealth(await mockBackend.listWatchdogHealth()),
  },
  /** 被控端远程访问监听与设备配对管理（默认操作 `"local"`，也可指定远端 `hostId`）。 */
  remoteAccess: {
    status: (hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<RemoteAccessStatus>(hostId, "remote_access_status", {}),
    configure: (input: RemoteAccessConfigureInput, hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<RemoteAccessStatus>(
        hostId,
        "remote_access_configure",
        input as unknown as Record<string, unknown>
      ),
    createPairing: (ttlSecs?: number | null, hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<PairingSession>(
        hostId,
        "remote_access_create_pairing",
        ttlSecs != null ? { ttl_secs: ttlSecs } : {}
      ),
    listDevices: (hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<PairedDevice[]>(hostId, "remote_access_list_devices", {}),
    revokeDevice: (deviceId: string, hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<PairedDevice>(hostId, "remote_access_revoke_device", { device_id: deviceId }),
    resetIdentity: (hostId: HostId = LOCAL_HOST_ID) =>
      hostRpc<RemoteAccessStatus>(hostId, "remote_access_reset_identity", {}),
  },
  getWindowContext: () =>
    isTauriEnv() ? call<WindowContext>("get_window_context") : mockBackend.getWindowContext(),
  hostInfo: () => (isTauriEnv() ? call<HostInfo>("host_info") : mockBackend.hostInfo()),
  setAppLocale: (locale: string) =>
    isTauriEnv()
      ? call<void>("set_app_locale", { locale }).catch(() => {})
      : Promise.resolve(),
  /** 使用系统默认浏览器打开外部链接（仅允许 http/https） */
  openExternalUrl: (url: string) => {
    if (isTauriEnv()) {
      return call<void>("open_external_url", { url });
    }
    window.open(url, "_blank", "noopener,noreferrer");
    return Promise.resolve();
  },
  fsListDir: (path?: string, includeFiles = false, showHidden = false) =>
    isTauriEnv()
      ? call<FsDirListing>("fs_list_dir", { path, includeFiles, showHidden })
      : mockBackend.fsListDir(path, includeFiles, showHidden),
  fsReadFile: (path: string) =>
    isTauriEnv()
      ? call<FsFileContent>("fs_read_file", { path })
      : mockBackend.fsReadFile(path),
  fsSearchFiles: (rootPath: string, query = "", limit = 40) =>
    isTauriEnv()
      ? call<FsSearchHit[]>("fs_search_files", { rootPath, query, limit })
      : mockBackend.fsSearchFiles(rootPath, query, limit),
  ptyOpen: (sessionId: string, cwd: string, cols: number, rows: number) =>
    isTauriEnv()
      ? call<PtyOpenResult>("pty_open", { sessionId, cwd, cols, rows })
      : mockBackend.ptyOpen(sessionId, cwd, cols, rows),
  ptyWrite: (sessionId: string, data: string) =>
    isTauriEnv()
      ? call<void>("pty_write", { sessionId, data })
      : mockBackend.ptyWrite(sessionId, data),
  ptyResize: (sessionId: string, cols: number, rows: number) =>
    isTauriEnv()
      ? call<void>("pty_resize", { sessionId, cols, rows })
      : mockBackend.ptyResize(sessionId, cols, rows),
  ptyClose: (sessionId: string) =>
    isTauriEnv()
      ? call<void>("pty_close", { sessionId })
      : mockBackend.ptyClose(sessionId),

  listWorkspaces: () =>
    isTauriEnv() ? call<WorkspaceRecord[]>("list_workspaces") : mockBackend.listWorkspaces(),
  registerWorkspace: (name: string, rootPath: string) =>
    isTauriEnv()
      ? call<WorkspaceRecord>("register_workspace", { name, rootPath })
      : mockBackend.registerWorkspace(name, rootPath),
  deleteWorkspace: (workspaceId: string) =>
    isTauriEnv()
      ? call<void>("delete_workspace", { workspaceId })
      : mockBackend.deleteWorkspace(workspaceId),

  listFlows: (workspaceId: string) =>
    isTauriEnv()
      ? call<FlowRecord[]>("list_flows", { workspaceId })
      : mockBackend.listFlows(workspaceId),
  startFlow: (
    workspaceId: string,
    workflowYaml: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("start_flow", {
          workspaceId,
          workflowYaml,
          inputs,
          flowId,
          worktree: worktree ?? null,
        })
      : mockBackend.startFlow(workspaceId, workflowYaml, inputs, flowId, worktree ?? null),
  /** 创建非工作流模式「普通对话」会话（直接透传给原生 Runtime，不注入 Agent / Skill / Hook / MCP） */
  startPlainChat: (
    workspaceId: string,
    runtimeId?: string,
    modelId?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("start_plain_chat", {
          workspaceId,
          runtimeId: runtimeId ?? null,
          modelId: modelId ?? null,
          worktree: worktree ?? null,
        })
      : mockBackend.startPlainChat(workspaceId, runtimeId, modelId, worktree ?? null),
  getFlowDetail: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<FlowDetail>("get_flow_detail", { workspaceId, flowId })
      : mockBackend.getFlowDetail(workspaceId, flowId),
  updateNodeAgent: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    agentId: string | null
  ) =>
    isTauriEnv()
      ? call<NodeRecord>("update_node_agent", {
          workspaceId,
          flowId,
          nodeKey,
          agentId,
        })
      : mockBackend.updateNodeAgent(workspaceId, flowId, nodeKey, agentId),
  dispatchNode: (workspaceId: string, flowId: string, nodeKey: string) =>
    isTauriEnv()
      ? call<NodeRecord>("dispatch_node", { workspaceId, flowId, nodeKey })
      : mockBackend.dispatchNode(workspaceId, flowId, nodeKey),
  expandDynamicNode: (workspaceId: string, flowId: string, containerKey: string) =>
    isTauriEnv()
      ? call<NodeRecord>("expand_dynamic_node", { workspaceId, flowId, containerKey })
      : mockBackend.expandDynamicNode(workspaceId, flowId, containerKey),
  executeNodeWithRuntime: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    brief: string,
    runtimeOverride?: string,
    modelOverride?: string,
    reasoningEffort?: string
  ) =>
    isTauriEnv()
      ? call<{ session_id: string | null; final_summary: string | null }>(
          "execute_node_with_runtime",
          {
            workspaceId,
            flowId,
            nodeKey,
            brief,
            runtimeOverride,
            modelOverride,
            reasoningEffort,
          }
        )
      : mockBackend.executeNodeWithRuntime(workspaceId, flowId, nodeKey),
  triggerRework: (workspaceId: string, flowId: string, targetNodeKey: string, reason: string) =>
    isTauriEnv()
      ? call<NodeRecord>("trigger_rework", { workspaceId, flowId, targetNodeKey, reason })
      : mockBackend.triggerRework(workspaceId, flowId, targetNodeKey),
  recoverFlow: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<{ flow_id: string; interrupted_nodes: string[]; pending_approvals: string[] }>(
          "recover_flow",
          { workspaceId, flowId }
        )
      : mockBackend.recoverFlow(workspaceId, flowId),
  archiveFlow: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<FlowRecord>("archive_flow", { workspaceId, flowId })
      : mockBackend.archiveFlow(workspaceId, flowId),
  unarchiveFlow: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<FlowRecord>("unarchive_flow", { workspaceId, flowId })
      : mockBackend.unarchiveFlow(workspaceId, flowId),
  deleteFlow: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<void>("delete_flow", { workspaceId, flowId })
      : mockBackend.deleteFlow(workspaceId, flowId),

  chatOrchestrator: (
    workspaceId: string,
    flowId: string,
    message: string,
    runtimeOverride?: string,
    modelOverride?: string,
    reasoningEffort?: string,
    attachments?: ChatAttachmentUpload[],
    handoffMode?: HandoffStrategy
  ) =>
    isTauriEnv()
      ? call<TranscriptItemRecord>("chat_orchestrator", {
          workspaceId,
          flowId,
          message,
          attachments: attachments ?? [],
          runtimeOverride,
          modelOverride,
          reasoningEffort,
          handoffMode,
        })
      : mockBackend.chatOrchestrator(workspaceId, flowId, message, attachments, handoffMode),
  interruptOrchestrator: (workspaceId: string, flowId: string, force?: boolean) =>
    isTauriEnv()
      ? call<string[]>("interrupt_orchestrator", {
          workspaceId,
          flowId,
          force: force ?? false,
        })
      : mockBackend.interruptOrchestrator(workspaceId, flowId, force),
  updateFlowRuntimeOptions: (input: UpdateFlowRuntimeOptionsInput, hostId?: HostId) => {
    const normalized = normalizeUpdateFlowRuntimeOptionsInput(input);
    return isTauriEnv()
      ? call<FlowRuntimeOptionsResult>("update_flow_runtime_options", {
          input: normalized,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.updateFlowRuntimeOptions(normalized);
  },
  listModelOptionPreferences: (runtimeId?: string | null, hostId?: HostId) =>
    isTauriEnv()
      ? call<ModelOptionPreferenceRecord[]>("list_model_option_preferences", {
          runtimeId: runtimeId ?? null,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.listModelOptionPreferences(runtimeId ?? null),
  respondRuntimePermission: (
    flowId: string,
    approvalId: string,
    decision: PermissionReplyDecision,
    feedback?: string | null,
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<RespondRuntimePermissionResult>("respond_runtime_permission", {
          flowId,
          approvalId,
          decision,
          feedback: feedback ?? null,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.respondRuntimePermission(flowId, approvalId, decision, feedback ?? null),
  listSubagentRuns: (flowId: string, hostId?: HostId) =>
    isTauriEnv()
      ? call<SubagentRunRecord[]>("list_subagent_runs", {
          flowId,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.listSubagentRuns(flowId),
  getSubagentTranscript: (flowId: string, subagentId: string, hostId?: HostId) =>
    isTauriEnv()
      ? call<TranscriptItemRecord[]>("get_subagent_transcript", {
          flowId,
          subagentId,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.getSubagentTranscript(flowId, subagentId),
  stopSubagent: (flowId: string, subagentId: string, hostId?: HostId) =>
    isTauriEnv()
      ? call<void>("stop_subagent", {
          flowId,
          subagentId,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.stopSubagent(flowId, subagentId),
  getFlowRuntimeV3State: (flowId: string, hostId?: HostId) =>
    isTauriEnv()
      ? call<FlowRuntimeV3State>("get_flow_runtime_v3_state", {
          flowId,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.getFlowRuntimeV3State(flowId),
  compactOrchestratorSession: (
    flowId: string,
    instructions?: string | null,
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<void>("compact_orchestrator_session", {
          flowId,
          instructions: instructions ?? null,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.compactOrchestratorSession(flowId, instructions ?? null),
  setOrchestratorAutoCompaction: (flowId: string, enabled: boolean, hostId?: HostId) =>
    isTauriEnv()
      ? call<void>("set_orchestrator_auto_compaction", {
          flowId,
          enabled,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.setOrchestratorAutoCompaction(flowId, enabled),
  rewindOrchestratorTurnV3: (
    flowId: string,
    targetTranscriptId: number,
    revertFiles = false,
    action: RewindAction = "apply",
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<RewindOrchestratorOutcome>("rewind_orchestrator_turn_v3", {
          flowId,
          targetTranscriptId,
          revertFiles,
          action,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.rewindOrchestratorTurnV3(flowId, targetTranscriptId, revertFiles, action),
  askSideQuestion: (
    flowId: string,
    question: string,
    history?: SideQuestionTurn[],
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<SideQuestionOutcome>("ask_side_question", {
          flowId,
          question,
          history: history ?? [],
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.askSideQuestion(flowId, question, history ?? []),
  enqueueNativeFollowup: (
    flowId: string,
    message: string,
    attachments?: ChatAttachmentUpload[],
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<void>("enqueue_native_followup", {
          flowId,
          message,
          attachments: attachments ?? [],
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.enqueueNativeFollowup(flowId, message, attachments ?? []),
  configureNativeQueue: (
    flowId: string,
    steeringMode?: QueueDeliveryMode | null,
    followupMode?: QueueDeliveryMode | null,
    clear = false,
    hostId?: HostId
  ) =>
    isTauriEnv()
      ? call<void>("configure_native_queue", {
          flowId,
          steeringMode: steeringMode ?? null,
          followupMode: followupMode ?? null,
          clear,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.configureNativeQueue(flowId, steeringMode ?? null, followupMode ?? null, clear),
  getSessionTurnDiffs: (flowId: string, hostId?: HostId) =>
    isTauriEnv()
      ? call<TurnDiffRecord[]>("get_session_turn_diffs", {
          flowId,
          ...(hostId ? { hostId } : {}),
        })
      : mockBackend.getSessionTurnDiffs(flowId),
  revertOrchestratorTurn: (workspaceId: string, flowId: string, transcriptItemId: number) =>
    isTauriEnv()
      ? call<number>("revert_orchestrator_turn", { workspaceId, flowId, transcriptItemId })
      : mockBackend.revertOrchestratorTurn(workspaceId, flowId, transcriptItemId),
  clearOrchestratorSession: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<TranscriptItemRecord>("clear_orchestrator_session", { workspaceId, flowId })
      : mockBackend.clearOrchestratorSession(workspaceId, flowId),
  forkOrchestratorTurn: (
    workspaceId: string,
    flowId: string,
    transcriptItemId: number,
    newTitle?: string | null
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("fork_orchestrator_turn", {
          workspaceId,
          flowId,
          transcriptItemId,
          newTitle: newTitle ?? null,
        })
      : mockBackend.forkOrchestratorTurn(workspaceId, flowId, transcriptItemId, newTitle ?? null),
  sendOrchestratorFollowup: (
    workspaceId: string,
    flowId: string,
    message: string,
    attachments?: ChatAttachmentUpload[]
  ) =>
    isTauriEnv()
      ? call<boolean>("send_orchestrator_followup", {
          workspaceId,
          flowId,
          message,
          attachments: attachments ?? [],
        })
      : mockBackend.sendOrchestratorFollowup(workspaceId, flowId, message, attachments),
  getChatAttachment: (workspaceId: string, flowId: string, relativePath: string) =>
    isTauriEnv()
      ? call<ChatAttachmentPreview>("get_chat_attachment", {
          workspaceId,
          flowId,
          relativePath,
        })
      : mockBackend.getChatAttachment(workspaceId, flowId, relativePath),
  listAgentSessions: (flowId: string) =>
    isTauriEnv()
      ? call<AgentSessionRecord[]>("list_agent_sessions", { flowId })
      : mockBackend.listAgentSessions(flowId),
  interruptNode: (workspaceId: string, flowId: string, nodeKey: string) =>
    isTauriEnv()
      ? call<NodeRecord>("interrupt_node", { workspaceId, flowId, nodeKey })
      : mockBackend.interruptNode(workspaceId, flowId, nodeKey),
  sendAgentMessage: (workspaceId: string, flowId: string, toSession: string, message: string) =>
    isTauriEnv()
      ? call<unknown>("send_agent_message", { workspaceId, flowId, toSession, message })
      : mockBackend.sendAgentMessage(workspaceId, flowId, toSession, message),
  listTranscripts: (
    flowId: string,
    channel?: string,
    nodeKey?: string
  ) =>
    isTauriEnv()
      ? call<TranscriptItemRecord[]>("list_transcripts", { flowId, channel, nodeKey })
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
      : mockBackend.getArtifactContent(workspaceId, flowId, artifactKey, version),
  getArtifactPreview: (workspaceId: string, flowId: string, artifactKey: string, version?: number) =>
    isTauriEnv()
      ? call<ArtifactPreview>("get_artifact_preview", { workspaceId, flowId, artifactKey, version })
      : mockBackend.getArtifactPreview(workspaceId, flowId, artifactKey, version),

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
  reopenReviewThread: (workspaceId: string, flowId: string, threadId: string) =>
    isTauriEnv()
      ? call<InlineCommentThread>("reopen_review_thread", { workspaceId, flowId, threadId })
      : mockBackend.reopenReviewThread(workspaceId, flowId, threadId),
  replyReviewThread: (
    workspaceId: string,
    flowId: string,
    threadId: string,
    body: string,
    author?: string
  ) =>
    isTauriEnv()
      ? call<InlineCommentThread>("reply_review_thread", {
          workspaceId,
          flowId,
          threadId,
          body,
          author,
        })
      : mockBackend.replyReviewThread(workspaceId, flowId, threadId, body, author),

  validateWorkflowYaml: (yaml: string) =>
    isTauriEnv()
      ? call<WorkflowValidationResult>("validate_workflow_yaml", { yaml })
      : mockBackend.validateWorkflowYaml(yaml),
  marketSearch: (query: string) =>
    isTauriEnv() ? call<MarketEntry[]>("market_search", { query }) : mockBackend.marketSearch(query),
  marketGetYaml: (id: string, version?: string) =>
    isTauriEnv()
      ? call<string>("market_get_yaml", { id, version })
      : mockBackend.marketGetYaml(id, version),
  marketGetLayout: (id: string, version?: string) =>
    isTauriEnv()
      ? call<string | null>("market_get_layout", { id, version })
      : mockBackend.marketGetLayout(id, version),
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
      : mockBackend.marketPublishFromYaml(
          id,
          name,
          version,
          description,
          tags,
          workflowYaml,
          layoutJson
        ),
  marketDeleteWorkflow: (id: string, version: string) =>
    isTauriEnv()
      ? call<void>("market_delete_workflow", { id, version })
      : mockBackend.marketDeleteWorkflow(id, version),

  probeRuntimes: () =>
    isTauriEnv() ? call<RuntimeInfo[]>("probe_runtimes") : mockBackend.probeRuntimes(),
  probeRuntimeCommands: (workspaceId: string, runtimeId: string, forceRefresh = false) =>
    isTauriEnv()
      ? call<RuntimeCommandsResult>("probe_runtime_commands", {
          workspaceId,
          runtimeId,
          forceRefresh,
        })
      : mockBackend.probeRuntimeCommands(workspaceId, runtimeId, forceRefresh),

  listPlugins: () =>
    isTauriEnv() ? call<PluginDescriptor[]>("list_plugins") : mockBackend.listPlugins(),
  loadPlugin: (name: string) =>
    isTauriEnv()
      ? call<PluginDescriptor[]>("load_plugin", { name })
      : mockBackend.loadPlugin(name),
  unloadPlugin: (name: string) =>
    isTauriEnv()
      ? call<PluginDescriptor[]>("unload_plugin", { name })
      : mockBackend.unloadPlugin(name),
  installPlugin: (sourceDir: string) =>
    isTauriEnv()
      ? call<PluginDescriptor[]>("install_plugin", { sourceDir })
      : mockBackend.installPlugin(sourceDir),
  uninstallPlugin: (name: string) =>
    isTauriEnv()
      ? call<PluginDescriptor[]>("uninstall_plugin", { name })
      : mockBackend.uninstallPlugin(name),
  getSecurityPolicyStatus: () =>
    isTauriEnv()
      ? call<SecurityPolicyStatus>("get_security_policy_status")
      : mockBackend.getSecurityPolicyStatus(),
  installPluginSpec: (req: InstallPluginRequest) =>
    isTauriEnv()
      ? call<InstallPluginResponse>("install_plugin_spec", { req })
      : mockBackend.installPluginSpec(req),
  verifyPluginsLock: () =>
    isTauriEnv()
      ? call<void>("verify_plugins_lock")
      : mockBackend.verifyPluginsLock(),
  listPluginExtensions: (pluginName?: string) =>
    isTauriEnv()
      ? call<PluginExtensionSnapshot[]>("list_plugin_extensions", {
          pluginName: pluginName ?? null,
        })
      : mockBackend.listPluginExtensions(pluginName),
  getPluginConfig: (pluginName: string) =>
    isTauriEnv()
      ? call<PluginConfigView>("get_plugin_config", { pluginName })
      : mockBackend.getPluginConfig(pluginName),
  savePluginConfig: (input: SavePluginConfigInput) =>
    isTauriEnv()
      ? call<PluginConfigView>("save_plugin_config", { input })
      : mockBackend.savePluginConfig(input),
  listPluginCommands: () =>
    isTauriEnv()
      ? call<IndexedCommand[]>("list_plugin_commands")
      : mockBackend.listPluginCommands(),
  executePluginCommand: (input: ExecutePluginCommandInput) =>
    isTauriEnv()
      ? call<ExecutePluginCommandResult>("execute_plugin_command", { input })
      : mockBackend.executePluginCommand(input),
  listPluginWorkflowNodes: () =>
    isTauriEnv()
      ? call<IndexedWorkflowNode[]>("list_plugin_workflow_nodes")
      : mockBackend.listPluginWorkflowNodes(),
  listPluginUiSlots: (kind?: UiSlotKind) =>
    isTauriEnv()
      ? call<IndexedUiSlot[]>("list_plugin_ui_slots", kind ? { kind } : {})
      : mockBackend.listPluginUiSlots(kind),
  renderPluginDeclarativeUi: (input: RenderPluginUiInput) =>
    isTauriEnv()
      ? call<Record<string, unknown>>("render_plugin_declarative_ui", { input })
      : mockBackend.renderPluginDeclarativeUi(input),
  preparePluginUiEntry: preparePluginUiEntryImpl,
  cancelPluginUiEntry: (id: string) => call<void>("cancel_plugin_ui_entry", { id }),
  invokePluginUiAction: (input: InvokePluginUiActionInput) =>
    isTauriEnv()
      ? call<InvokePluginUiActionResult>("invoke_plugin_ui_action", { input })
      : mockBackend.invokePluginUiAction(input),
  listPluginBundles: () =>
    isTauriEnv()
      ? call<SavedBundleRecord[]>("list_plugin_bundles")
      : mockBackend.listPluginBundles(),
  exportPluginBundle: (input: ExportPluginBundleInput) =>
    isTauriEnv()
      ? call<ExportPluginBundleResult>("export_plugin_bundle", { input })
      : mockBackend.exportPluginBundle(input),
  applyPluginBundle: (input: ApplyPluginBundleInput) =>
    isTauriEnv()
      ? call<BundleApplyOutcome>("apply_plugin_bundle", { input })
      : mockBackend.applyPluginBundle(input),
  switchBundleProfile: (input: SwitchBundleProfileInput) =>
    isTauriEnv()
      ? call<BundleSwitchOutcome>("switch_bundle_profile", { input })
      : mockBackend.switchBundleProfile(input),

  listRuntimeConfigs: () =>
    isTauriEnv() ? call<RuntimeView[]>("list_runtime_configs") : mockBackend.listRuntimeConfigs(),
  scanRuntime: (runtimeId: string) =>
    isTauriEnv()
      ? call<RuntimeView>("scan_runtime", { runtimeId })
      : mockBackend.scanRuntime(runtimeId),
  scanLocalRuntimes: () =>
    isTauriEnv() ? call<RuntimeView[]>("scan_local_runtimes") : mockBackend.scanLocalRuntimes(),
  saveRuntimeConfig: (input: RuntimeConfigInput) =>
    isTauriEnv()
      ? call<RuntimeView>("save_runtime_config", { input })
      : mockBackend.saveRuntimeConfig(input),

  updateWorkspaceConfig: (input: WorkspaceConfigInput) =>
    isTauriEnv()
      ? call<WorkspaceRecord>("update_workspace_config", { input })
      : mockBackend.updateWorkspaceConfig(input),

  listAgents: () =>
    isTauriEnv() ? call<AgentProfile[]>("list_agents") : mockBackend.listAgents(),
  saveAgent: (input: AgentProfileInput) =>
    isTauriEnv() ? call<AgentProfile>("save_agent", { input }) : mockBackend.saveAgent(input),
  deleteAgent: (id: string) =>
    isTauriEnv() ? call<void>("delete_agent", { id }) : mockBackend.deleteAgent(id),
  resetBuiltinAgent: (id: string) =>
    isTauriEnv()
      ? call<AgentProfile>("reset_builtin_agent", { id })
      : mockBackend.resetBuiltinAgent(id),
  previewMergedAgentConfig: (workspaceId: string, agentId: string) =>
    isTauriEnv()
      ? call<MergedConfigPreview>("preview_merged_agent_config", { workspaceId, agentId })
      : mockBackend.previewMergedAgentConfig(workspaceId, agentId),

  listSharedSkills: () =>
    isTauriEnv() ? call<SharedSkill[]>("list_shared_skills") : mockBackend.listSharedSkills(),
  importSkillFromPath: (sourcePath: string) =>
    isTauriEnv()
      ? call<SharedSkill>("import_skill_from_path", { sourcePath })
      : mockBackend.importSkillFromPath(sourcePath),
  deleteSharedSkill: (id: string) =>
    isTauriEnv() ? call<void>("delete_shared_skill", { id }) : mockBackend.deleteSharedSkill(id),
  scanLocalSkills: () =>
    isTauriEnv() ? call<SharedSkill[]>("scan_local_skills") : mockBackend.scanLocalSkills(),

  listSharedMcps: () =>
    isTauriEnv() ? call<SharedMcpServer[]>("list_shared_mcps") : mockBackend.listSharedMcps(),
  saveSharedMcp: (input: SharedMcpInput) =>
    isTauriEnv()
      ? call<SharedMcpServer>("save_shared_mcp", { input })
      : mockBackend.saveSharedMcp(input),
  deleteSharedMcp: (id: string) =>
    isTauriEnv() ? call<void>("delete_shared_mcp", { id }) : mockBackend.deleteSharedMcp(id),
  scanLocalMcps: () =>
    isTauriEnv() ? call<SharedMcpServer[]>("scan_local_mcps") : mockBackend.scanLocalMcps(),

  listAllFlowsOverview: () =>
    isTauriEnv()
      ? call<FlowOverview[]>("list_all_flows_overview")
      : mockBackend.listAllFlowsOverview(),
  previewEffectiveNodeConfig: (input: EffectiveNodeConfigInput) =>
    isTauriEnv()
      ? call<EffectiveNodeConfig>("preview_effective_node_config", { input })
      : mockBackend.previewEffectiveNodeConfig(input),
  saveSharedSkill: (input: SaveSharedSkillInput) =>
    isTauriEnv()
      ? call<SharedSkill>("save_shared_skill", { input })
      : mockBackend.saveSharedSkill(input),
  testSharedMcp: (input: SharedMcpInput) =>
    isTauriEnv()
      ? call<McpTestResult>("test_shared_mcp", { input })
      : mockBackend.testSharedMcp(input),
  updateNodeOverrides: (input: NodeOverrideInput) =>
    isTauriEnv()
      ? call<NodeRecord>("update_node_overrides", { input })
      : mockBackend.updateNodeOverrides(input),
  applyGraphPatchTx: (workspaceId: string, flowId: string, patch: GraphPatchTx) =>
    isTauriEnv()
      ? call<GraphPatchOutcome>("apply_graph_patch_tx", { workspaceId, flowId, patch })
      : mockBackend.applyGraphPatchTx(workspaceId, flowId, patch),
  proposeGraphPatch: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    reason: string,
    patch: GraphPatchTx
  ) =>
    isTauriEnv()
      ? call<ApprovalRecord>("propose_graph_patch", {
          workspaceId,
          flowId,
          nodeKey,
          reason,
          patch,
        })
      : mockBackend.proposeGraphPatch(workspaceId, flowId, nodeKey, reason, patch),

  updateFlowResilience: (
    workspaceId: string,
    flowId: string,
    autonomyProfile: AutonomyProfile,
    resilience: ResiliencePolicy
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("update_flow_resilience", {
          workspaceId,
          flowId,
          autonomyProfile,
          resilience,
        })
      : mockBackend.updateFlowResilience(workspaceId, flowId, autonomyProfile, resilience),

  listWatchdogHealth: () =>
    isTauriEnv()
      ? call<WatchdogHealthItem[]>("list_watchdog_health")
      : mockBackend.listWatchdogHealth(),

  getMetricsSummary: (flowId?: string | null) =>
    isTauriEnv()
      ? call<FlowMetricsSummary>("get_metrics_summary", { flowId: flowId ?? null })
      : mockBackend.getMetricsSummary(flowId ?? null),

  getUsageSummary: (query: UsageSummaryQuery) =>
    isTauriEnv()
      ? call<UsageSummaryPayload>("get_usage_summary", { query })
      : mockBackend.getUsageSummary(query),

  getUsageStatus: () =>
    isTauriEnv()
      ? call<UsageStatusPayload>("get_usage_status")
      : mockBackend.getUsageStatus(),

  triggerUsageScan: (runtimeId?: string | null, fullRebuild = false) =>
    isTauriEnv()
      ? call<UsageStatusPayload>("trigger_usage_scan", {
          runtimeId: runtimeId ?? null,
          fullRebuild,
        })
      : mockBackend.triggerUsageScan(runtimeId ?? null, fullRebuild),

  saveUsageSettings: (settings: UsageSettings) =>
    isTauriEnv()
      ? call<UsageStatusPayload>("save_usage_settings", { settings })
      : mockBackend.saveUsageSettings(settings),

  exportUsageData: (format: ExportFormat, query: UsageSummaryQuery) =>
    isTauriEnv()
      ? call<string>("export_usage_data", { format, query })
      : mockBackend.exportUsageData(format, query),

  getFleetAudit: (params?: {
    workspaceId?: string | null;
    workflowId?: string | null;
    modelId?: string | null;
    templateVersion?: string | null;
    category?: string | null;
  }) =>
    isTauriEnv()
      ? call<FleetAuditBundle>("get_fleet_audit", {
          workspaceId: params?.workspaceId ?? null,
          workflowId: params?.workflowId ?? null,
          modelId: params?.modelId ?? null,
          templateVersion: params?.templateVersion ?? null,
          category: params?.category ?? null,
        })
      : mockBackend.getFleetAudit(params),

  listEvalCases: (workflowId?: string | null) =>
    isTauriEnv()
      ? call<EvalCaseRecord[]>("list_eval_cases", { workflowId: workflowId ?? null })
      : mockBackend.listEvalCases(workflowId ?? null),

  runEvalSuite: (params?: {
    workspaceId?: string | null;
    workflowId?: string | null;
    candidateOverlayId?: string | null;
  }) =>
    isTauriEnv()
      ? call<EvalSuiteReport>("run_eval_suite", {
          workspaceId: params?.workspaceId ?? null,
          workflowId: params?.workflowId ?? null,
          candidateOverlayId: params?.candidateOverlayId ?? null,
        })
      : mockBackend.runEvalSuite(params),

  listPromptTemplates: () =>
    isTauriEnv()
      ? call<PromptTemplateItem[]>("list_prompt_templates")
      : mockBackend.listPromptTemplates(),

  savePromptTemplateOverride: (relPath: string, content: string) =>
    isTauriEnv()
      ? call<PromptTemplateItem>("save_prompt_template_override", { relPath, content })
      : mockBackend.savePromptTemplateOverride(relPath, content),

  resetPromptTemplateOverride: (relPath: string) =>
    isTauriEnv()
      ? call<PromptTemplateItem>("reset_prompt_template_override", { relPath })
      : mockBackend.resetPromptTemplateOverride(relPath),

  listRsiProposals: (params?: { flowId?: string | null; status?: string | null; limit?: number | null }) =>
    isTauriEnv()
      ? call<RsiProposalRecord[]>("list_rsi_proposals", {
          flowId: params?.flowId ?? null,
          status: params?.status ?? null,
          limit: params?.limit ?? null,
        })
      : mockBackend.listRsiProposals(params),

  transitionRsiProposal: (params: {
    workspaceId?: string | null;
    proposalId: string;
    action: "approve" | "reject" | "apply" | "rollback";
    reason?: string | null;
  }) =>
    isTauriEnv()
      ? call<RsiProposalRecord>("transition_rsi_proposal", {
          workspaceId: params.workspaceId ?? null,
          proposalId: params.proposalId,
          action: params.action,
          reason: params.reason ?? null,
        })
      : mockBackend.transitionRsiProposal(params),

  exportEvalFromIncident: (params: { workspaceId?: string | null; incidentId: string }) =>
    isTauriEnv()
      ? call<EvalCaseRecord>("export_eval_from_incident", {
          workspaceId: params.workspaceId ?? null,
          incidentId: params.incidentId,
        })
      : mockBackend.exportEvalFromIncident(params),

  replayFlow: (params: { workspaceId?: string | null; flowId: string }) =>
    isTauriEnv()
      ? call<FlowReplayReport>("replay_flow", {
          workspaceId: params.workspaceId ?? null,
          flowId: params.flowId,
        })
      : mockBackend.replayFlow(params),

  getProjectHarnessConfig: (workspaceId: string) =>
    isTauriEnv()
      ? call<Record<string, string>>("get_project_harness_config", { workspaceId })
      : mockBackend.getProjectHarnessConfig(workspaceId),

  saveProjectHarnessConfig: (workspaceId: string, checks: Record<string, string>) =>
    isTauriEnv()
      ? call<Record<string, string>>("save_project_harness_config", { workspaceId, checks })
      : mockBackend.saveProjectHarnessConfig(workspaceId, checks),

  listWorkspaceWorktrees: (workspaceId: string) =>
    isTauriEnv()
      ? call<WorktreeInfo[]>("list_workspace_worktrees", { workspaceId })
      : mockBackend.listWorkspaceWorktrees(workspaceId),

  /** 跨项目或按项目列出全部 Worktree（可控制是否包含外部手动创建的工作树） */
  listAllWorktrees: (workspaceId?: string | null, includeExternal = true) =>
    isTauriEnv()
      ? call<WorktreeInfo[]>("list_all_worktrees", {
          workspaceId: workspaceId ?? null,
          includeExternal,
        })
      : mockBackend.listAllWorktrees(workspaceId ?? null, includeExternal),

  /** 获取项目分支快照（当前分支、本地/远端分支列表与默认基线） */
  listWorkspaceBranches: (workspaceId: string) =>
    isTauriEnv()
      ? call<WorkspaceBranchSnapshot>("list_workspace_branches", { workspaceId })
      : mockBackend.listWorkspaceBranches(workspaceId),

  /** 在项目主目录切换或创建本地分支 */
  switchWorkspaceBranch: (workspaceId: string, branch: string, createNew = false) =>
    isTauriEnv()
      ? call<{ branch: string }>("switch_workspace_branch", {
          workspaceId,
          branch,
          createNew,
        })
      : mockBackend.switchWorkspaceBranch(workspaceId, branch, createNew),

  /** 按项目配置创建独立 Worktree（含共享目录、拷贝与异步 Setup） */
  createWorktree: (workspaceId: string, spec: WorktreeCreateSpec) =>
    isTauriEnv()
      ? call<WorktreeCreateResult>("create_worktree", { workspaceId, spec })
      : mockBackend.createWorktree(workspaceId, spec),

  /** 删除前体检 Worktree 状态（未提交改动、领先提交、绑定会话与活跃终端） */
  inspectWorktree: (workspaceId: string, worktreePath: string) =>
    isTauriEnv()
      ? call<WorktreeInspection>("inspect_worktree", { workspaceId, worktreePath })
      : mockBackend.inspectWorktree(workspaceId, worktreePath),

  /** 安全移除 Worktree（自动关闭目录占用终端，支持保留分支与未合并强删快照保护） */
  removeWorktreeSafe: (
    workspaceId: string,
    worktreePath: string,
    branchAction: WorktreeBranchAction,
    forceRemoveDir = false
  ) =>
    isTauriEnv()
      ? call<WorktreeRemoveResult>("remove_worktree_safe", {
          workspaceId,
          worktreePath,
          branchAction,
          forceRemoveDir,
        })
      : mockBackend.removeWorktreeSafe(workspaceId, worktreePath, branchAction, forceRemoveDir),

  /** 批量安全移除多个 Worktree 并汇总释放与分支保护结果 */
  batchRemoveWorktrees: (items: BatchWorktreeRemoveItem[]) =>
    isTauriEnv()
      ? call<BatchWorktreeRemoveResult>("batch_remove_worktrees", { items })
      : mockBackend.batchRemoveWorktrees(items),

  /** 当会话绑定的工作树目录被外部删除时，重建或切回项目主目录 */
  recreateSessionWorktree: (
    workspaceId: string,
    flowId: string,
    mode: WorktreeRecreateMode
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("recreate_session_worktree", { workspaceId, flowId, mode })
      : mockBackend.recreateSessionWorktree(workspaceId, flowId, mode),

  /** 重试执行 Worktree 初始化 Setup 脚本 */
  retryWorktreeSetup: (workspaceId: string, worktreePath: string) =>
    isTauriEnv()
      ? call<WorktreeSetupState>("retry_worktree_setup", { workspaceId, worktreePath })
      : mockBackend.retryWorktreeSetup(workspaceId, worktreePath),

  /** 查询指定 Worktree 的 Setup 执行状态与日志尾部 */
  getWorktreeSetupLog: (worktreePath: string) =>
    isTauriEnv()
      ? call<WorktreeSetupState>("get_worktree_setup_log", { worktreePath })
      : mockBackend.getWorktreeSetupLog(worktreePath),

  /** 读取项目级 Worktree 配置 */
  getWorkspaceWorktreeConfig: (workspaceId: string) =>
    isTauriEnv()
      ? call<WorkspaceWorktreeConfig>("get_workspace_worktree_config", { workspaceId })
      : mockBackend.getWorkspaceWorktreeConfig(workspaceId),

  /** 保存项目级 Worktree 配置 */
  saveWorkspaceWorktreeConfig: (workspaceId: string, config: WorkspaceWorktreeConfig) =>
    isTauriEnv()
      ? call<WorkspaceWorktreeConfig>("save_workspace_worktree_config", {
          workspaceId,
          config,
        })
      : mockBackend.saveWorkspaceWorktreeConfig(workspaceId, config),

  /** 读取全局 Worktree 托管设置 */
  getWorktreeGlobalSettings: () =>
    isTauriEnv()
      ? call<WorktreeGlobalSettings>("get_worktree_global_settings")
      : mockBackend.getWorktreeGlobalSettings(),

  /** 保存全局 Worktree 托管设置 */
  saveWorktreeGlobalSettings: (settings: WorktreeGlobalSettings) =>
    isTauriEnv()
      ? call<WorktreeGlobalSettings>("save_worktree_global_settings", { settings })
      : mockBackend.saveWorktreeGlobalSettings(settings),

  /** 在系统文件管理器中打开本地目录或文件 */
  openPathInFileManager: (path: string) =>
    isTauriEnv()
      ? call<void>("open_path_in_file_manager", { path })
      : mockBackend.openPathInFileManager(path),

  mergeWorktree: (workspaceId: string, worktreePath: string, targetBranch: string) =>
    isTauriEnv()
      ? call<WorktreeMergeOutcome>("merge_worktree", {
          workspaceId,
          worktreePath,
          targetBranch,
        })
      : mockBackend.mergeWorktree(workspaceId, worktreePath, targetBranch),

  removeWorktree: (workspaceId: string, worktreePath: string, force = false) =>
    isTauriEnv()
      ? call<void>("remove_worktree", { workspaceId, worktreePath, force })
      : mockBackend.removeWorktree(workspaceId, worktreePath, force),

  listNotificationChannels: () =>
    isTauriEnv()
      ? call<NotificationChannel[]>("list_notification_channels")
      : mockBackend.listNotificationChannels(),

  saveNotificationChannel: (input: NotificationChannelInput) =>
    isTauriEnv()
      ? call<NotificationChannel>("save_notification_channel", { input })
      : mockBackend.saveNotificationChannel(input),

  deleteNotificationChannel: (id: string) =>
    isTauriEnv()
      ? call<void>("delete_notification_channel", { id })
      : mockBackend.deleteNotificationChannel(id),

  testNotificationChannel: (id: string) =>
    isTauriEnv()
      ? call<NotificationTestResult>("test_notification_channel", { id })
      : mockBackend.testNotificationChannel(id),

  forkFlowFromNode: (workspaceId: string, request: TimeTravelForkRequest) =>
    isTauriEnv()
      ? call<TimeTravelForkOutcome>("fork_flow_from_node", { workspaceId, request })
      : mockBackend.forkFlowFromNode(workspaceId, request),

  exportFlowAsPlaybook: (
    workspaceId: string,
    flowId: string,
    request: PlaybookExportRequest
  ) =>
    isTauriEnv()
      ? call<PlaybookExportResult>("export_flow_as_playbook", {
          workspaceId,
          flowId,
          request,
        })
      : mockBackend.exportFlowAsPlaybook(workspaceId, flowId, request),

  marketListPackageFiles: (id: string, version: string) =>
    isTauriEnv()
      ? call<PackageFileEntry[]>("market_list_package_files", { id, version })
      : mockBackend.marketListPackageFiles(id, version),

  marketReadPackageFile: (id: string, version: string, relPath: string) =>
    isTauriEnv()
      ? call<PackageFileContent>("market_read_package_file", { id, version, relPath })
      : mockBackend.marketReadPackageFile(id, version, relPath),

  marketSavePackageFile: (id: string, version: string, relPath: string, content: string) =>
    isTauriEnv()
      ? call<MarketEntry>("market_save_package_file", { id, version, relPath, content })
      : mockBackend.marketSavePackageFile(id, version, relPath, content),

  marketDeletePackageFile: (id: string, version: string, relPath: string) =>
    isTauriEnv()
      ? call<MarketEntry>("market_delete_package_file", { id, version, relPath })
      : mockBackend.marketDeletePackageFile(id, version, relPath),

  studioCopilotGenerate: (request: StudioCopilotRequest) =>
    isTauriEnv()
      ? call<StudioCopilotResult>("studio_copilot_generate", { request })
      : mockBackend.studioCopilotGenerate(request),

  studioCopilotChat: (request: StudioCopilotChatRequest) =>
    isTauriEnv()
      ? call<StudioCopilotChatResponse>("studio_copilot_chat", { request })
      : mockBackend.studioCopilotChat(request),

  studioCopilotGetState: (sessionId?: string | null) =>
    isTauriEnv()
      ? call<StudioCopilotSessionSnapshot>("studio_copilot_get_state", {
          sessionId: sessionId ?? null,
        })
      : mockBackend.studioCopilotGetState(sessionId ?? null),

  studioCopilotListSessions: (workflowId?: string | null) =>
    isTauriEnv()
      ? call<StudioCopilotSessionSummary[]>("studio_copilot_list_sessions", {
          workflowId: workflowId ?? null,
        })
      : mockBackend.studioCopilotListSessions(workflowId ?? null),

  studioCopilotRenameSession: (sessionId: string, title: string) =>
    isTauriEnv()
      ? call<StudioCopilotSessionSummary>("studio_copilot_rename_session", {
          sessionId,
          title,
        })
      : mockBackend.studioCopilotRenameSession(sessionId, title),

  studioCopilotBindWorkflow: (params: {
    sessionId: string;
    workflowId: string;
    workflowName?: string | null;
    entryKey?: string | null;
    isDraft?: boolean;
  }) =>
    isTauriEnv()
      ? call<StudioCopilotSessionSummary>("studio_copilot_bind_workflow", {
          sessionId: params.sessionId,
          workflowId: params.workflowId,
          workflowName: params.workflowName ?? null,
          entryKey: params.entryKey ?? null,
          isDraft: Boolean(params.isDraft),
        })
      : mockBackend.studioCopilotBindWorkflow(params),

  studioCopilotDeleteSession: (sessionId: string) =>
    isTauriEnv()
      ? call<void>("studio_copilot_delete_session", { sessionId })
      : mockBackend.studioCopilotDeleteSession(sessionId),

  studioCopilotInterrupt: (sessionId: string) =>
    isTauriEnv()
      ? call<void>("studio_copilot_interrupt", { sessionId })
      : mockBackend.studioCopilotInterrupt(sessionId),

  studioCopilotReset: (sessionId: string) =>
    isTauriEnv()
      ? call<void>("studio_copilot_reset", { sessionId })
      : mockBackend.studioCopilotReset(sessionId),

  studioCopilotSubmitApproval: (
    sessionId: string,
    approvalId: string,
    verdict: ApprovalVerdict
  ) =>
    isTauriEnv()
      ? call<ApprovalRecord>("studio_copilot_submit_approval", {
          sessionId,
          approvalId,
          verdict,
        })
      : mockBackend.studioCopilotSubmitApproval(sessionId, approvalId, verdict),

  onStudioCopilotDelta: (handler: (payload: StudioCopilotDeltaPayload) => void) =>
    isTauriEnv()
      ? subscribeTauriEvent<StudioCopilotDeltaPayload>("zeroflow://studio-copilot-delta", handler)
      : Promise.resolve(mockBackend.subscribeStudioCopilotDelta(handler)),

  onStudioCopilotApproval: (handler: (payload: StudioCopilotApprovalEventPayload) => void) =>
    isTauriEnv()
      ? subscribeTauriEvent<StudioCopilotApprovalEventPayload>(
          "zeroflow://studio-copilot-approval",
          handler
        )
      : Promise.resolve(mockBackend.subscribeStudioCopilotApproval(handler)),

  assetMarketCatalog: (query = "") =>
    isTauriEnv()
      ? call<AssetMarketCatalog>("asset_market_catalog", { query })
      : mockBackend.assetMarketCatalog(query),

  listAssetPlugins: () =>
    isTauriEnv()
      ? call<AssetPluginSummary[]>("list_asset_plugins")
      : mockBackend.listAssetPlugins(),

  importAssetPlugin: (sourcePath: string, overwrite = false) =>
    isTauriEnv()
      ? call<AssetPluginSummary>("import_asset_plugin", { sourcePath, overwrite })
      : mockBackend.importAssetPlugin(sourcePath, overwrite),

  exportAssetPlugin: (pluginId: string, outputPath: string) =>
    isTauriEnv()
      ? call<AssetPluginExportResult>("export_asset_plugin", { pluginId, outputPath })
      : mockBackend.exportAssetPlugin(pluginId, outputPath),

  exportCustomAssetPlugin: (input: ExportCustomAssetPluginInput) =>
    isTauriEnv()
      ? call<AssetPluginExportResult>("export_custom_asset_plugin", { input })
      : mockBackend.exportCustomAssetPlugin(input),

  /** 将前端导出的图片（十六进制字符串）写入本机路径，返回实际保存路径 */
  saveExportImage: (path: string, dataHex: string) =>
    isTauriEnv()
      ? call<string>("save_export_image", { path, dataHex })
      : Promise.reject(new Error("当前环境不支持指定路径保存图片")),

  toggleAssetPlugin: (pluginId: string, enabled: boolean) =>
    isTauriEnv()
      ? call<AssetPluginSummary>("toggle_asset_plugin", { pluginId, enabled })
      : mockBackend.toggleAssetPlugin(pluginId, enabled),

  uninstallAssetPlugin: (pluginId: string) =>
    isTauriEnv()
      ? call<void>("uninstall_asset_plugin", { pluginId })
      : mockBackend.uninstallAssetPlugin(pluginId),

  upsertSharedTemplate: (input: SharedTemplateInput) =>
    isTauriEnv()
      ? call<AssetTemplate>("upsert_shared_template", { input })
      : mockBackend.upsertSharedTemplate(input),

  deleteSharedTemplate: (id: string) =>
    isTauriEnv()
      ? call<void>("delete_shared_template", { id })
      : mockBackend.deleteSharedTemplate(id),

  importTemplateFromPath: (sourcePath: string) =>
    isTauriEnv()
      ? call<AssetTemplate[]>("import_template_from_path", { sourcePath })
      : mockBackend.importTemplateFromPath(sourcePath),

  // v8.0 M2–M6：zf daemon / Bot 可组合助手 / ActionItem / IM 通道与配对 / 协作群聊
  daemonStatus: () =>
    isTauriEnv() ? call<DaemonStatusDto>("daemon_status") : mockBotBackend.daemonStatus(),

  listBots: (tag?: string, enabledOnly = false) =>
    isTauriEnv()
      ? call<BotSummaryRecord[]>("bot_list", { tag: tag ?? null, enabledOnly })
      : mockBotBackend.listBots(tag, enabledOnly),

  showBot: (botId: string) =>
    isTauriEnv() ? call<BotDetailView>("bot_show", { botId }) : mockBotBackend.showBot(botId),

  createBot: (input: CreateBotInput) =>
    isTauriEnv() ? call<BotDetailView>("bot_create", { input }) : mockBotBackend.createBot(input),

  updateBotConfig: (config: BotConfig) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_update", { config })
      : mockBotBackend.updateBotConfig(config),

  getBotToml: (botId: string) =>
    isTauriEnv() ? call<BotTomlView>("bot_get_toml", { botId }) : mockBotBackend.getBotToml(botId),

  updateBotToml: (botId: string, content: string) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_update_toml", { botId, content })
      : mockBotBackend.updateBotToml(botId, content),

  patchBot: (botId: string, key: string, value: string) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_patch", { botId, key, value })
      : mockBotBackend.patchBot(botId, key, value),

  setBotMode: (botId: string, input: UpdateBotModeInput) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_mode_set", { botId, input })
      : mockBotBackend.setBotMode(botId, input),

  cloneBot: (srcBotId: string, newBotId: string, newName?: string) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_clone", { srcBotId, newBotId, newName: newName ?? null })
      : mockBotBackend.cloneBot(srcBotId, newBotId, newName),

  deleteBot: (botId: string, purgeMemory = false) =>
    isTauriEnv()
      ? call<void>("bot_delete", { botId, purgeMemory })
      : mockBotBackend.deleteBot(botId),

  setBotEnabled: (botId: string, enabled: boolean) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_set_enabled", { botId, enabled })
      : mockBotBackend.setBotEnabled(botId, enabled),

  bindBotWorkflow: (botId: string, binding: BotWorkflowBindingConfig) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_bind_workflow", { botId, binding })
      : mockBotBackend.bindBotWorkflow(botId, binding),

  unbindBotWorkflow: (botId: string, bindingId: string) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_unbind_workflow", { botId, bindingId })
      : mockBotBackend.unbindBotWorkflow(botId, bindingId),

  bindBotChannel: (
    botId: string,
    accountId: string,
    dmPolicy: DmPolicy = "pairing",
    groupPolicy: GroupAccessPolicy = "allowlist",
    isPrimary = false
  ) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_bind_channel", {
          botId,
          accountId,
          dmPolicy,
          groupPolicy,
          isPrimary,
        })
      : mockBotBackend.bindBotChannel(botId, accountId, dmPolicy, groupPolicy, isPrimary),

  unbindBotChannel: (botId: string, accountId: string) =>
    isTauriEnv()
      ? call<BotDetailView>("bot_unbind_channel", { botId, accountId })
      : mockBotBackend.unbindBotChannel(botId, accountId),

  listBotMemoryFiles: (botId: string) =>
    isTauriEnv()
      ? call<string[]>("bot_memory_list", { botId })
      : mockBotBackend.listBotMemoryFiles(botId),

  readBotMemoryFile: (botId: string, file: string) =>
    isTauriEnv()
      ? call<string>("bot_memory_read", { botId, file })
      : mockBotBackend.readBotMemoryFile(botId, file),

  writeBotMemoryFile: (botId: string, file: string, content: string) =>
    isTauriEnv()
      ? call<void>("bot_memory_write", { botId, file, content })
      : mockBotBackend.writeBotMemoryFile(botId, file, content),

  chatWithBot: (req: {
    bot_id: string;
    message: string;
    session_scope?: string;
    profile?: string | null;
    target_host_id?: string | null;
  }) =>
    isTauriEnv() ? call<BotTurnResponse>("bot_chat", { req }) : mockBotBackend.chatWithBot(req),

  listBotMessages: (botId: string, sessionScope = "desktop:main", limit = 200) =>
    isTauriEnv()
      ? call<BotMessageRecord[]>("bot_messages", { botId, sessionScope, limit })
      : mockBotBackend.listBotMessages(botId, sessionScope, limit),

  listBotSessionScopes: (botId: string) =>
    isTauriEnv()
      ? call<BotSessionScopeSummary[]>("bot_session_scopes", { botId })
      : mockBotBackend.listBotSessionScopes(botId),

  runBotHeartbeat: (botId: string) =>
    isTauriEnv()
      ? call<HeartbeatRunResult>("bot_run_heartbeat", { botId })
      : mockBotBackend.runBotHeartbeat(botId),

  listActionItems: (filter?: {
    status?: ActionItemStatus | null;
    owner_ref?: string | null;
    flow_id?: string | null;
    room_id?: string | null;
    active_only?: boolean;
  }) =>
    isTauriEnv()
      ? call<ActionItemRecord[]>("action_list", { filter: filter ?? {} })
      : mockBotBackend.listActionItems(filter),

  addActionItem: (input: CreateActionItemInput) =>
    isTauriEnv()
      ? call<ActionItemRecord>("action_add", { input })
      : mockBotBackend.addActionItem(input),

  updateActionItem: (id: string, status: ActionItemStatus, note?: string) =>
    isTauriEnv()
      ? call<ActionItemRecord>("action_update", { id, status, note: note ?? null })
      : mockBotBackend.updateActionItem(id, status),

  doneActionItem: (id: string, note?: string) =>
    isTauriEnv()
      ? call<ActionItemRecord>("action_done", { id, note: note ?? null })
      : mockBotBackend.doneActionItem(id),

  listChannelPlugins: () =>
    isTauriEnv()
      ? call<ChannelPluginInfo[]>("channel_plugin_list")
      : mockBotBackend.listChannelPlugins(),

  listChannelAccounts: () =>
    isTauriEnv()
      ? call<ChannelAccountRecord[]>("channel_account_list")
      : mockBotBackend.listChannelAccounts(),

  upsertChannelAccount: (input: UpsertChannelAccountInput) =>
    isTauriEnv()
      ? call<ChannelAccountRecord>("channel_account_upsert", { input })
      : mockBotBackend.upsertChannelAccount(input),

  removeChannelAccount: (accountId: string) =>
    isTauriEnv()
      ? call<void>("channel_account_remove", { accountId })
      : mockBotBackend.removeChannelAccount(accountId),

  testChannelAccount: (accountId: string) =>
    isTauriEnv()
      ? call<ChannelAccountRecord>("channel_account_test", { accountId })
      : mockBotBackend.testChannelAccount(accountId),

  connectChannelAccount: (accountId: string) =>
    isTauriEnv()
      ? call<ChannelAccountRecord>("channel_account_connect", { accountId })
      : mockBotBackend.connectChannelAccount(accountId),

  disconnectChannelAccount: (accountId: string) =>
    isTauriEnv()
      ? call<void>("channel_account_disconnect", { accountId })
      : mockBotBackend.disconnectChannelAccount(accountId),

  listChannelPairings: (pendingOnly = false) =>
    isTauriEnv()
      ? call<ChannelPairingRecord[]>("channel_pairing_list", { pendingOnly })
      : mockBotBackend.listChannelPairings(pendingOnly),

  approveChannelPairing: (code: string) =>
    isTauriEnv()
      ? call<ChannelPairingRecord>("channel_pairing_approve", { code })
      : mockBotBackend.approveChannelPairing(code),

  rejectChannelPairing: (code: string) =>
    isTauriEnv()
      ? call<ChannelPairingRecord>("channel_pairing_reject", { code })
      : mockBotBackend.rejectChannelPairing(code),

  listChannelContacts: (accountId?: string | null, limit = 50) =>
    isTauriEnv()
      ? call<ChannelContactRecord[]>("channel_contacts_list", {
          accountId: accountId ?? null,
          limit,
        })
      : mockBotBackend.listChannelContacts(accountId ?? null, limit),

  // v8.0 M3：CollaborationRoom 多 Bot 群聊与飞书真实拉群
  listRooms: (includeArchived = false) =>
    isTauriEnv()
      ? call<CollaborationRoomRecord[]>("room_list", { includeArchived })
      : mockBotBackend.listRooms(includeArchived),

  showRoom: (roomId: string) =>
    isTauriEnv() ? call<RoomDetailView>("room_show", { roomId }) : mockBotBackend.showRoom(roomId),

  createRoom: (input: CreateRoomInput) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_create", { input })
      : mockBotBackend.createRoom(input),

  inviteRoomMembers: (
    roomId: string,
    botIds: string[],
    memberIds: string[],
    botDisplayNames?: Record<string, string>
  ) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_invite", {
          roomId,
          botIds,
          memberIds,
          botDisplayNames: botDisplayNames ?? null,
        })
      : mockBotBackend.inviteRoomMembers(roomId, botIds, memberIds, botDisplayNames),

  kickRoomMembers: (roomId: string, botIds: string[], memberIds: string[]) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_kick", { roomId, botIds, memberIds })
      : mockBotBackend.kickRoomMembers(roomId, botIds, memberIds),

  bindRoomExternal: (roomId: string, accountId: string, externalChatId: string) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_bind_external", { roomId, accountId, externalChatId })
      : mockBotBackend.bindRoomExternal(roomId, accountId, externalChatId),

  sendRoomMessage: (
    roomId: string,
    text: string,
    options?: {
      senderKind?: string;
      senderId?: string;
      triggerBots?: boolean;
      asyncBots?: boolean;
    }
  ) =>
    isTauriEnv()
      ? call<RoomSendResult>("room_send", {
          roomId,
          text,
          senderKind: options?.senderKind ?? "human",
          senderId: options?.senderId ?? "owner",
          triggerBots: options?.triggerBots ?? true,
          asyncBots: options?.asyncBots ?? false,
        })
      : mockBotBackend.sendRoomMessage(roomId, text, options),

  delegateRoomBot: (
    roomId: string,
    fromBotId: string,
    targetBotId: string,
    brief: string,
    currentHopDepth = 0
  ) =>
    isTauriEnv()
      ? call<RoomDelegateResult>("room_delegate", {
          roomId,
          fromBotId,
          targetBotId,
          brief,
          currentHopDepth,
        })
      : mockBotBackend.delegateRoomBot(roomId, fromBotId, targetBotId, brief, currentHopDepth),

  listRoomMessages: (roomId: string, limit = 50) =>
    isTauriEnv()
      ? call<RoomMessageRecord[]>("room_messages", { roomId, limit })
      : mockBotBackend.listRoomMessages(roomId, limit),

  archiveRoom: (roomId: string, archiveExternal = false) =>
    isTauriEnv()
      ? call<CollaborationRoomRecord>("room_archive", { roomId, archiveExternal })
      : mockBotBackend.archiveRoom(roomId),

  updateRoomBlackboard: (roomId: string, blackboard: RoomBlackboard) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_update_blackboard", { roomId, blackboard })
      : mockBotBackend.updateRoomBlackboard(roomId, blackboard),

  setRoomAvatar: (roomId: string, avatar: string | null) =>
    isTauriEnv()
      ? call<RoomDetailView>("room_set_avatar", { roomId, avatar })
      : mockBotBackend.setRoomAvatar(roomId, avatar),

  // v8.0 M4：工作流优化体检、审计日志与 Daemon 启停/开机自启
  optimizeWorkflowWithBot: (params: {
    botId: string;
    workflowId: string;
    instruction?: string | null;
    currentYamlOverride?: string | null;
    runtimeIdOverride?: string | null;
  }) =>
    isTauriEnv()
      ? call<WorkflowOptimizationReportDto>("bot_optimize_workflow", params)
      : mockBotBackend.optimizeWorkflowWithBot(params),

  listBotAuditLogs: (botId: string, limit = 30) =>
    isTauriEnv()
      ? call<BotAuditLogRecord[]>("bot_audit_list", { botId, limit })
      : mockBotBackend.listBotAuditLogs(botId, limit),

  startDaemonBackground: () =>
    isTauriEnv()
      ? call<DaemonStatusDto>("daemon_start_background")
      : mockBotBackend.startDaemonBackground(),

  stopDaemon: () => (isTauriEnv() ? call<void>("daemon_stop") : mockBotBackend.stopDaemon()),

  installDaemonService: (dryRun = false) =>
    isTauriEnv()
      ? call<DaemonServiceInstallDto>("daemon_install_service", { dryRun })
      : mockBotBackend.installDaemonService(dryRun),

  uninstallDaemonService: (dryRun = false) =>
    isTauriEnv()
      ? call<DaemonServiceInstallDto>("daemon_uninstall_service", { dryRun })
      : mockBotBackend.uninstallDaemonService(dryRun),
};

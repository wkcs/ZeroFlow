import { invoke } from "@tauri-apps/api/core";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { mockBackend } from "./preview/mockBackend";
import { mockBotBackend } from "./preview/mockBotBackend";
import { mockHostBackend, type LocalRpcDelegate } from "./preview/mockHostBackend";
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
  PtySessionSummary,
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
  ExportPluginBundleInput,
  ExportPluginBundleResult,
  FleetAuditBundle,
  FlowDetail,
  FlowMetricsSummary,
  FlowOverview,
  FlowRecord,
  FlowReplayReport,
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
  NodeOverrideInput,
  NodeRecord,
  NotificationChannel,
  NotificationChannelInput,
  NotificationTestResult,
  PackageFileContent,
  PackageFileEntry,
  PlaybookExportRequest,
  PlaybookExportResult,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  PromptTemplateItem,
  RemoteProbeResult,
  RenderPluginUiInput,
  ResiliencePolicy,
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
  StudioCopilotApprovalEventPayload,
  StudioCopilotChatRequest,
  StudioCopilotChatResponse,
  StudioCopilotDeltaPayload,
  StudioCopilotRequest,
  PtyOpenResult,
  StudioCopilotResult,
  StudioCopilotSessionSnapshot,
  StudioCopilotSessionSummary,
  TimeTravelForkOutcome,
  TimeTravelForkRequest,
  TranscriptItemRecord,
  UiSlotKind,
  WatchdogHealthItem,
  WindowContext,
  WorktreeInfo,
  WorktreeMergeOutcome,
  WorkflowValidationResult,
  WorkspaceConfigInput,
  WorkspaceRecord,
} from "./types";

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

/** 浏览器预览模式下本机 `host_rpc` 委托，确保 `api.forHost("local")` 在纯浏览器中完整可用。 */
const localPreviewRpcDelegate: LocalRpcDelegate = async (method, params) => {
  switch (method) {
    case "host_info":
      return mockBackend.hostInfo();
    case "list_workspaces":
      return mockBackend.listWorkspaces();
    case "register_workspace":
      return mockBackend.registerWorkspace(String(params.name ?? ""), String(params.root_path ?? ""));
    case "delete_workspace":
      return mockBackend.deleteWorkspace(String(params.workspace_id ?? ""));
    case "update_workspace_config":
      return mockBackend.updateWorkspaceConfig(params.input as WorkspaceConfigInput);
    case "list_flows":
      return mockBackend.listFlows(String(params.workspace_id ?? ""));
    case "list_all_flows_overview":
      return mockBackend.listAllFlowsOverview();
    case "start_flow":
      return mockBackend.startFlow(
        String(params.workspace_id ?? ""),
        String(params.workflow_yaml ?? ""),
        (params.inputs as Record<string, unknown>) ?? {},
        typeof params.flow_id === "string" ? params.flow_id : undefined
      );
    case "start_plain_chat":
      return mockBackend.startPlainChat(
        String(params.workspace_id ?? ""),
        typeof params.runtime_id === "string" ? params.runtime_id : undefined,
        typeof params.model_id === "string" ? params.model_id : undefined
      );
    case "get_flow_detail":
      return mockBackend.getFlowDetail(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "archive_flow":
      return mockBackend.archiveFlow(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "unarchive_flow":
      return mockBackend.unarchiveFlow(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "delete_flow":
      return mockBackend.deleteFlow(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "recover_flow":
      return mockBackend.recoverFlow(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "chat_orchestrator":
      return mockBackend.chatOrchestrator(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.message ?? ""),
        params.attachments as ChatAttachmentUpload[] | undefined,
        params.handoff_mode as HandoffStrategy | undefined
      );
    case "interrupt_orchestrator":
      return mockBackend.interruptOrchestrator(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "list_transcripts":
      return mockBackend.listTranscripts(
        String(params.flow_id ?? ""),
        typeof params.channel === "string" ? params.channel : undefined,
        typeof params.node_key === "string" ? params.node_key : undefined
      );
    case "list_artifacts":
      return mockBackend.listArtifacts(String(params.flow_id ?? ""));
    case "list_approvals":
      return mockBackend.listApprovals(
        typeof params.flow_id === "string" ? params.flow_id : undefined
      );
    case "submit_approval":
      return mockBackend.submitApproval(
        String(params.workspace_id ?? ""),
        String(params.approval_id ?? ""),
        params.verdict as ApprovalVerdict
      );
    case "fs_list_dir":
      return mockBackend.fsListDir(
        typeof params.path === "string" ? params.path : undefined,
        Boolean(params.include_files),
        Boolean(params.show_hidden)
      );
    case "fs_read_file":
      return mockBackend.fsReadFile(String(params.path ?? ""));
    case "fs_search_files":
      return mockBackend.fsSearchFiles(
        String(params.root_path ?? ""),
        String(params.query ?? ""),
        typeof params.limit === "number" ? params.limit : 40
      );
    case "pty_open":
      return mockBackend.ptyOpen(
        String(params.session_id ?? ""),
        String(params.cwd ?? ""),
        Number(params.cols ?? 80),
        Number(params.rows ?? 24)
      );
    case "pty_write":
      return mockBackend.ptyWrite(String(params.session_id ?? ""), String(params.data ?? ""));
    case "pty_resize":
      return mockBackend.ptyResize(
        String(params.session_id ?? ""),
        Number(params.cols ?? 80),
        Number(params.rows ?? 24)
      );
    case "pty_close":
      return mockBackend.ptyClose(String(params.session_id ?? ""));
    case "pty_list":
      return [];
    case "ports_list":
      return mockHostBackend.hostsListPorts(LOCAL_HOST_ID);
    case "daemon_status":
      return mockBotBackend.daemonStatus();
    case "daemon_logs":
      return mockHostBackend.hostsDaemonAction(LOCAL_HOST_ID, "logs", {
        tailLines: typeof params.tail_lines === "number" ? params.tail_lines : 200,
      });
    case "list_runtime_configs":
      return mockBackend.listRuntimeConfigs();
    case "scan_runtime":
      return mockBackend.scanRuntime(String(params.runtime_id ?? ""));
    case "scan_local_runtimes":
      return mockBackend.scanLocalRuntimes();
    case "probe_runtimes":
      return mockBackend.probeRuntimes();
    case "probe_runtime_commands":
      return mockBackend.probeRuntimeCommands(
        String(params.workspace_id ?? ""),
        String(params.runtime_id ?? ""),
        Boolean(params.force_refresh)
      );
    case "save_runtime_config":
      return mockBackend.saveRuntimeConfig(params.input as RuntimeConfigInput);
    case "list_shared_skills":
      return mockBackend.listSharedSkills();
    case "import_skill_from_path":
      return mockBackend.importSkillFromPath(String(params.source_path ?? ""));
    case "save_shared_skill":
      return mockBackend.saveSharedSkill(params.input as SaveSharedSkillInput);
    case "delete_shared_skill":
      return mockBackend.deleteSharedSkill(String(params.id ?? ""));
    case "scan_local_skills":
      return mockBackend.scanLocalSkills();
    case "list_shared_mcps":
      return mockBackend.listSharedMcps();
    case "save_shared_mcp":
      return mockBackend.saveSharedMcp(params.input as SharedMcpInput);
    case "delete_shared_mcp":
      return mockBackend.deleteSharedMcp(String(params.id ?? ""));
    case "test_shared_mcp":
      return mockBackend.testSharedMcp(params.input as SharedMcpInput);
    case "scan_local_mcps":
      return mockBackend.scanLocalMcps();
    case "list_agents":
      return mockBackend.listAgents();
    case "save_agent":
      return mockBackend.saveAgent(params.input as AgentProfileInput);
    case "delete_agent":
      return mockBackend.deleteAgent(String(params.id ?? ""));
    case "reset_builtin_agent":
      return mockBackend.resetBuiltinAgent(String(params.id ?? ""));
    case "preview_merged_agent_config":
      return mockBackend.previewMergedAgentConfig(
        String(params.workspace_id ?? ""),
        String(params.agent_id ?? "")
      );
    case "list_plugins":
      return mockBackend.listPlugins();
    case "load_plugin":
      return mockBackend.loadPlugin(String(params.name ?? ""));
    case "unload_plugin":
      return mockBackend.unloadPlugin(String(params.name ?? ""));
    case "install_plugin":
      return mockBackend.installPlugin(String(params.source_dir ?? ""));
    case "uninstall_plugin":
      return mockBackend.uninstallPlugin(String(params.name ?? ""));
    case "get_security_policy_status":
      return mockBackend.getSecurityPolicyStatus();
    case "install_plugin_spec":
      return mockBackend.installPluginSpec(params.req as InstallPluginRequest);
    case "verify_plugins_lock":
      return mockBackend.verifyPluginsLock();
    case "list_plugin_extensions":
      return mockBackend.listPluginExtensions(
        typeof params.plugin_name === "string" ? params.plugin_name : undefined
      );
    case "get_plugin_config":
      return mockBackend.getPluginConfig(String(params.plugin_name ?? ""));
    case "save_plugin_config":
      return mockBackend.savePluginConfig(params.input as SavePluginConfigInput);
    case "list_plugin_bundles":
      return mockBackend.listPluginBundles();
    case "export_plugin_bundle":
      return mockBackend.exportPluginBundle(params.input as ExportPluginBundleInput);
    case "apply_plugin_bundle":
      return mockBackend.applyPluginBundle(params.input as ApplyPluginBundleInput);
    case "switch_bundle_profile":
      return mockBackend.switchBundleProfile(params.input as SwitchBundleProfileInput);
    case "channel_plugin_list":
      return mockBotBackend.listChannelPlugins();
    case "channel_account_list":
      return mockBotBackend.listChannelAccounts();
    case "channel_account_upsert":
      return mockBotBackend.upsertChannelAccount(params as unknown as UpsertChannelAccountInput);
    case "channel_account_remove":
      return mockBotBackend.removeChannelAccount(String(params.account_id ?? ""));
    case "channel_account_test":
      return mockBotBackend.testChannelAccount(String(params.account_id ?? ""));
    case "channel_account_connect":
      return mockBotBackend.connectChannelAccount(String(params.account_id ?? ""));
    case "channel_account_disconnect":
      return mockBotBackend.disconnectChannelAccount(String(params.account_id ?? ""));
    case "channel_pairing_list":
      return mockBotBackend.listChannelPairings(Boolean(params.pending_only));
    case "channel_pairing_approve":
      return mockBotBackend.approveChannelPairing(String(params.code ?? ""));
    case "channel_pairing_reject":
      return mockBotBackend.rejectChannelPairing(String(params.code ?? ""));
    case "daemon_install_service":
      return mockBotBackend.installDaemonService(Boolean(params.dry_run));
    case "daemon_uninstall_service":
      return mockBotBackend.uninstallDaemonService(Boolean(params.dry_run));
    case "list_prompt_templates":
      return mockBackend.listPromptTemplates();
    case "save_prompt_template_override":
      return mockBackend.savePromptTemplateOverride(
        String(params.rel_path ?? ""),
        String(params.content ?? "")
      );
    case "reset_prompt_template_override":
      return mockBackend.resetPromptTemplateOverride(String(params.rel_path ?? ""));
    case "bot_list":
      return mockBotBackend.listBots(
        typeof params.tag === "string" ? params.tag : undefined,
        Boolean(params.enabled_only)
      );
    case "bot_show":
      return mockBotBackend.showBot(String(params.bot_id ?? ""));
    case "bot_create":
      return mockBotBackend.createBot(params as unknown as CreateBotInput);
    case "bot_update":
      return mockBotBackend.updateBotConfig(params.config as BotConfig);
    case "bot_set_enabled":
      return mockBotBackend.setBotEnabled(String(params.bot_id ?? ""), Boolean(params.enabled));
    case "bot_delete":
      return mockBotBackend.deleteBot(String(params.bot_id ?? ""));
    case "bot_clone":
      return mockBotBackend.cloneBot(
        String(params.src_bot_id ?? ""),
        String(params.new_bot_id ?? ""),
        typeof params.new_name === "string" ? params.new_name : undefined
      );
    case "bot_get_toml":
      return mockBotBackend.getBotToml(String(params.bot_id ?? ""));
    case "bot_update_toml":
      return mockBotBackend.updateBotToml(
        String(params.bot_id ?? ""),
        String(params.content ?? "")
      );
    case "bot_patch":
      return mockBotBackend.patchBot(
        String(params.bot_id ?? ""),
        String(params.key ?? ""),
        String(params.value ?? "")
      );
    case "bot_mode_set":
      return mockBotBackend.setBotMode(
        String(params.bot_id ?? ""),
        params as unknown as UpdateBotModeInput
      );
    case "bot_bind_workflow":
      return mockBotBackend.bindBotWorkflow(
        String(params.bot_id ?? ""),
        params.binding as BotWorkflowBindingConfig
      );
    case "bot_unbind_workflow":
      return mockBotBackend.unbindBotWorkflow(
        String(params.bot_id ?? ""),
        String(params.binding_id ?? "")
      );
    case "bot_bind_channel":
      return mockBotBackend.bindBotChannel(
        String(params.bot_id ?? ""),
        String(params.account_id ?? ""),
        (params.dm_policy as DmPolicy) ?? "pairing",
        (params.group_policy as GroupAccessPolicy) ?? "allowlist",
        Boolean(params.is_primary)
      );
    case "bot_unbind_channel":
      return mockBotBackend.unbindBotChannel(
        String(params.bot_id ?? ""),
        String(params.account_id ?? "")
      );
    case "bot_memory_list":
      return mockBotBackend.listBotMemoryFiles(String(params.bot_id ?? ""));
    case "bot_memory_read": {
      const content = await mockBotBackend.readBotMemoryFile(
        String(params.bot_id ?? ""),
        String(params.file ?? "")
      );
      return {
        bot_id: String(params.bot_id ?? ""),
        file: String(params.file ?? ""),
        content,
      };
    }
    case "bot_memory_write":
      return mockBotBackend.writeBotMemoryFile(
        String(params.bot_id ?? ""),
        String(params.file ?? ""),
        String(params.content ?? "")
      );
    case "bot_run_heartbeat":
      return mockBotBackend.runBotHeartbeat(String(params.bot_id ?? ""));
    case "bot_audit_list":
      return mockBotBackend.listBotAuditLogs(
        String(params.bot_id ?? ""),
        typeof params.limit === "number" ? params.limit : 50
      );
    case "bot_optimize_workflow":
      return mockBotBackend.optimizeWorkflowWithBot({
        botId: String(params.bot_id ?? ""),
        workflowId: String(params.workflow_id ?? ""),
        instruction: typeof params.instruction === "string" ? params.instruction : null,
      });
    case "action_list":
      return mockBotBackend.listActionItems(params as Record<string, unknown>);
    case "action_add":
      return mockBotBackend.addActionItem(params as unknown as CreateActionItemInput);
    case "action_done":
      return mockBotBackend.doneActionItem(String(params.id ?? ""));
    case "bot_chat":
      return mockBotBackend.chatWithBot(
        params as unknown as {
          bot_id: string;
          message: string;
          session_scope?: string;
          profile?: string | null;
          target_host_id?: string | null;
        }
      );
    case "bot_messages":
      return mockBotBackend.listBotMessages(
        String(params.bot_id ?? ""),
        typeof params.session_scope === "string" ? params.session_scope : "desktop:main",
        typeof params.limit === "number" ? params.limit : 200
      );
    case "bot_session_scopes":
      return mockBotBackend.listBotSessionScopes(String(params.bot_id ?? ""));
    case "room_list":
      return mockBotBackend.listRooms(Boolean(params.include_archived));
    case "room_show":
      return mockBotBackend.showRoom(String(params.room_id ?? ""));
    case "room_messages":
      return mockBotBackend.listRoomMessages(
        String(params.room_id ?? ""),
        typeof params.limit === "number" ? params.limit : 50
      );
    case "list_workspace_worktrees":
      return mockBackend.listWorkspaceWorktrees(String(params.workspace_id ?? ""));
    case "merge_worktree":
      return mockBackend.mergeWorktree(
        String(params.workspace_id ?? ""),
        String(params.worktree_path ?? ""),
        String(params.target_branch ?? "")
      );
    case "remove_worktree":
      return mockBackend.removeWorktree(
        String(params.workspace_id ?? ""),
        String(params.worktree_path ?? ""),
        Boolean(params.force)
      );
    case "list_watchdog_health":
      return mockBackend.listWatchdogHealth();
    case "get_metrics_summary":
      return mockBackend.getMetricsSummary(
        typeof params.flow_id === "string" ? params.flow_id : null
      );
    case "get_fleet_audit":
      return mockBackend.getFleetAudit({
        workspaceId: typeof params.workspace_id === "string" ? params.workspace_id : null,
        workflowId: typeof params.workflow_id === "string" ? params.workflow_id : null,
        modelId: typeof params.model_id === "string" ? params.model_id : null,
        templateVersion:
          typeof params.template_version === "string" ? params.template_version : null,
        category: typeof params.category === "string" ? params.category : null,
      });
    case "list_eval_cases":
      return mockBackend.listEvalCases(
        typeof params.workflow_id === "string" ? params.workflow_id : null
      );
    case "run_eval_suite":
      return mockBackend.runEvalSuite({
        workspaceId: typeof params.workspace_id === "string" ? params.workspace_id : null,
        workflowId: typeof params.workflow_id === "string" ? params.workflow_id : null,
        candidateOverlayId:
          typeof params.candidate_overlay_id === "string" ? params.candidate_overlay_id : null,
      });
    case "list_rsi_proposals":
      return mockBackend.listRsiProposals({
        flowId: typeof params.flow_id === "string" ? params.flow_id : null,
        status: typeof params.status === "string" ? params.status : null,
        limit: typeof params.limit === "number" ? params.limit : null,
      });
    case "transition_rsi_proposal":
      return mockBackend.transitionRsiProposal({
        workspaceId: typeof params.workspace_id === "string" ? params.workspace_id : null,
        proposalId: String(params.proposal_id ?? ""),
        action: params.action as "approve" | "reject" | "apply" | "rollback",
        reason: typeof params.reason === "string" ? params.reason : null,
      });
    case "export_eval_from_incident":
      return mockBackend.exportEvalFromIncident({
        workspaceId: typeof params.workspace_id === "string" ? params.workspace_id : null,
        incidentId: String(params.incident_id ?? ""),
      });
    case "replay_flow":
      return mockBackend.replayFlow({
        workspaceId: typeof params.workspace_id === "string" ? params.workspace_id : null,
        flowId: String(params.flow_id ?? ""),
      });
    case "list_notification_channels":
      return mockBackend.listNotificationChannels();
    case "save_notification_channel":
      return mockBackend.saveNotificationChannel(params.input as NotificationChannelInput);
    case "delete_notification_channel":
      return mockBackend.deleteNotificationChannel(String(params.id ?? ""));
    case "test_notification_channel":
      return mockBackend.testNotificationChannel(String(params.id ?? ""));
    case "channel_contacts_list":
      return mockBotBackend.listChannelContacts(
        typeof params.account_id === "string" ? params.account_id : null,
        typeof params.limit === "number" ? params.limit : 50
      );
    case "validate_workflow_yaml":
      return mockBackend.validateWorkflowYaml(String(params.yaml ?? ""));
    case "market_search":
      return mockBackend.marketSearch(String(params.query ?? ""));
    case "market_get_yaml":
      return mockBackend.marketGetYaml(
        String(params.id ?? ""),
        typeof params.version === "string" ? params.version : undefined
      );
    case "market_get_layout":
      return mockBackend.marketGetLayout(
        String(params.id ?? ""),
        typeof params.version === "string" ? params.version : undefined
      );
    case "market_publish_from_yaml":
      return mockBackend.marketPublishFromYaml(
        String(params.id ?? ""),
        String(params.name ?? ""),
        String(params.version ?? "1.0.0"),
        String(params.description ?? ""),
        Array.isArray(params.tags) ? params.tags.map(String) : [],
        String(params.workflow_yaml ?? ""),
        typeof params.layout_json === "string" ? params.layout_json : undefined
      );
    case "get_project_harness_config":
      return mockBackend.getProjectHarnessConfig(String(params.workspace_id ?? ""));
    case "save_project_harness_config":
      return mockBackend.saveProjectHarnessConfig(
        String(params.workspace_id ?? ""),
        (params.checks as Record<string, string>) ?? {}
      );
    case "asset_market_catalog":
      return mockBackend.assetMarketCatalog(String(params.query ?? ""));
    case "update_node_overrides":
      return mockBackend.updateNodeOverrides(params.input as NodeOverrideInput);
    case "apply_graph_patch_tx":
      return mockBackend.applyGraphPatchTx(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        params.patch as GraphPatchTx
      );
    case "update_flow_resilience":
      return mockBackend.updateFlowResilience(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        params.autonomy_profile as AutonomyProfile,
        params.resilience as ResiliencePolicy
      );
    case "fork_flow_from_node":
      return mockBackend.forkFlowFromNode(
        String(params.workspace_id ?? ""),
        params.request as TimeTravelForkRequest
      );
    case "export_flow_as_playbook":
      return mockBackend.exportFlowAsPlaybook(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        params.request as PlaybookExportRequest
      );
    case "list_plugin_commands":
      return mockBackend.listPluginCommands();
    case "execute_plugin_command":
      return mockBackend.executePluginCommand(params.input as ExecutePluginCommandInput);
    case "list_plugin_ui_slots":
      return mockBackend.listPluginUiSlots(
        typeof params.kind === "string" ? (params.kind as UiSlotKind) : undefined
      );
    case "render_plugin_declarative_ui":
      return mockBackend.renderPluginDeclarativeUi(params.input as RenderPluginUiInput);
    case "invoke_plugin_ui_action":
      return mockBackend.invokePluginUiAction(params.input as InvokePluginUiActionInput);
    default:
      throw new Error(`预览模式未模拟本机 RPC 方法: \`${method}\``);
  }
};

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

/** 构造严格绑定到指定 `hostId` 的多机 RPC 客户端（内层参数统一 snake_case 对齐 protocol.rs）。 */
export function createHostApi(hostId: HostId) {
  const boundHostId = hostId.trim();
  if (!boundHostId) {
    throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: api.forHost 必须传入有效 hostId`);
  }
  const rpc = <T>(method: string, params: Record<string, unknown> = {}) =>
    hostRpc<T>(boundHostId, method, params);

  return {
    hostId: boundHostId,
    rpc,
    hostInfo: () => rpc<HostInfo>("host_info"),
    listWorkspaces: () => rpc<WorkspaceRecord[]>("list_workspaces"),
    registerWorkspace: (name: string, rootPath: string) =>
      rpc<WorkspaceRecord>("register_workspace", { name, root_path: rootPath }),
    deleteWorkspace: (workspaceId: string) =>
      rpc<void>("delete_workspace", { workspace_id: workspaceId }),
    updateWorkspaceConfig: (input: WorkspaceConfigInput) =>
      rpc<WorkspaceRecord>("update_workspace_config", { input }),
    getProjectHarnessConfig: (workspaceId: string) =>
      rpc<Record<string, string>>("get_project_harness_config", { workspace_id: workspaceId }),
    saveProjectHarnessConfig: (workspaceId: string, checks: Record<string, string>) =>
      rpc<Record<string, string>>("save_project_harness_config", {
        workspace_id: workspaceId,
        checks,
      }),
    listFlows: (workspaceId: string) =>
      rpc<FlowRecord[]>("list_flows", { workspace_id: workspaceId }),
    listAllFlowsOverview: () => rpc<FlowOverview[]>("list_all_flows_overview"),
    startFlow: (
      workspaceId: string,
      workflowYaml: string,
      inputs: Record<string, unknown>,
      flowId?: string
    ) =>
      rpc<FlowRecord>("start_flow", {
        workspace_id: workspaceId,
        workflow_yaml: workflowYaml,
        inputs,
        flow_id: flowId ?? null,
      }),
    startPlainChat: (workspaceId: string, runtimeId?: string, modelId?: string) =>
      rpc<FlowRecord>("start_plain_chat", {
        workspace_id: workspaceId,
        runtime_id: runtimeId ?? null,
        model_id: modelId ?? null,
      }),
    getFlowDetail: (workspaceId: string, flowId: string) =>
      rpc<FlowDetail>("get_flow_detail", { workspace_id: workspaceId, flow_id: flowId }),
    archiveFlow: (workspaceId: string, flowId: string) =>
      rpc<FlowRecord>("archive_flow", { workspace_id: workspaceId, flow_id: flowId }),
    unarchiveFlow: (workspaceId: string, flowId: string) =>
      rpc<FlowRecord>("unarchive_flow", { workspace_id: workspaceId, flow_id: flowId }),
    deleteFlow: (workspaceId: string, flowId: string) =>
      rpc<void>("delete_flow", { workspace_id: workspaceId, flow_id: flowId }),
    recoverFlow: (workspaceId: string, flowId: string) =>
      rpc<{ flow_id: string; interrupted_nodes: string[]; pending_approvals: string[] }>(
        "recover_flow",
        { workspace_id: workspaceId, flow_id: flowId }
      ),
    updateNodeAgent: (
      workspaceId: string,
      flowId: string,
      nodeKey: string,
      agentId: string | null
    ) =>
      rpc<NodeRecord>("update_node_agent", {
        workspace_id: workspaceId,
        flow_id: flowId,
        node_key: nodeKey,
        agent_id: agentId,
      }),
    dispatchNode: (workspaceId: string, flowId: string, nodeKey: string) =>
      rpc<NodeRecord>("dispatch_node", {
        workspace_id: workspaceId,
        flow_id: flowId,
        node_key: nodeKey,
      }),
    expandDynamicNode: (workspaceId: string, flowId: string, containerKey: string) =>
      rpc<NodeRecord>("expand_dynamic_node", {
        workspace_id: workspaceId,
        flow_id: flowId,
        container_key: containerKey,
      }),
    executeNodeWithRuntime: (
      workspaceId: string,
      flowId: string,
      nodeKey: string,
      brief: string,
      runtimeOverride?: string,
      modelOverride?: string,
      reasoningEffort?: string
    ) =>
      rpc<{ session_id: string | null; final_summary: string | null }>(
        "execute_node_with_runtime",
        {
          workspace_id: workspaceId,
          flow_id: flowId,
          node_key: nodeKey,
          brief,
          runtime_override: runtimeOverride ?? null,
          model_override: modelOverride ?? null,
          reasoning_effort: reasoningEffort ?? null,
        }
      ),
    triggerRework: (workspaceId: string, flowId: string, targetNodeKey: string, reason: string) =>
      rpc<NodeRecord>("trigger_rework", {
        workspace_id: workspaceId,
        flow_id: flowId,
        target_node_key: targetNodeKey,
        reason,
      }),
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
      rpc<TranscriptItemRecord>("chat_orchestrator", {
        workspace_id: workspaceId,
        flow_id: flowId,
        message,
        attachments: attachments ?? [],
        runtime_override: runtimeOverride ?? null,
        model_override: modelOverride ?? null,
        reasoning_effort: reasoningEffort ?? null,
        handoff_mode: handoffMode ?? null,
      }),
    interruptOrchestrator: (workspaceId: string, flowId: string) =>
      rpc<string[]>("interrupt_orchestrator", { workspace_id: workspaceId, flow_id: flowId }),
    revertOrchestratorTurn: (workspaceId: string, flowId: string, transcriptItemId: number) =>
      rpc<number>("revert_orchestrator_turn", {
        workspace_id: workspaceId,
        flow_id: flowId,
        transcript_item_id: transcriptItemId,
      }),
    clearOrchestratorSession: (workspaceId: string, flowId: string) =>
      rpc<TranscriptItemRecord>("clear_orchestrator_session", {
        workspace_id: workspaceId,
        flow_id: flowId,
      }),
    forkOrchestratorTurn: (workspaceId: string, flowId: string, transcriptItemId: number) =>
      rpc<FlowRecord>("fork_orchestrator_turn", {
        workspace_id: workspaceId,
        flow_id: flowId,
        transcript_item_id: transcriptItemId,
      }),
    sendOrchestratorFollowup: (
      workspaceId: string,
      flowId: string,
      message: string,
      attachments?: ChatAttachmentUpload[]
    ) =>
      rpc<boolean>("send_orchestrator_followup", {
        workspace_id: workspaceId,
        flow_id: flowId,
        message,
        attachments: attachments ?? [],
      }),
    getChatAttachment: (workspaceId: string, flowId: string, relativePath: string) =>
      rpc<ChatAttachmentPreview>("get_chat_attachment", {
        workspace_id: workspaceId,
        flow_id: flowId,
        relative_path: relativePath,
      }),
    listAgentSessions: (flowId: string) =>
      rpc<AgentSessionRecord[]>("list_agent_sessions", { flow_id: flowId }),
    interruptNode: (workspaceId: string, flowId: string, nodeKey: string) =>
      rpc<NodeRecord>("interrupt_node", {
        workspace_id: workspaceId,
        flow_id: flowId,
        node_key: nodeKey,
      }),
    sendAgentMessage: (workspaceId: string, flowId: string, toSession: string, message: string) =>
      rpc<unknown>("send_agent_message", {
        workspace_id: workspaceId,
        flow_id: flowId,
        to_session: toSession,
        message,
      }),
    listTranscripts: (flowId: string, channel?: string, nodeKey?: string) =>
      rpc<TranscriptItemRecord[]>("list_transcripts", {
        flow_id: flowId,
        channel: channel ?? null,
        node_key: nodeKey ?? null,
      }),
    listArtifacts: (flowId: string) =>
      rpc<ArtifactVersionRecord[]>("list_artifacts", { flow_id: flowId }),
    getArtifactDiff: (
      workspaceId: string,
      flowId: string,
      artifactKey: string,
      fromVersion?: number,
      toVersion?: number
    ) =>
      rpc<string>("get_artifact_diff", {
        workspace_id: workspaceId,
        flow_id: flowId,
        artifact_key: artifactKey,
        from_version: fromVersion ?? null,
        to_version: toVersion ?? null,
      }),
    getArtifactContent: (
      workspaceId: string,
      flowId: string,
      artifactKey: string,
      version?: number
    ) =>
      rpc<string>("get_artifact_content", {
        workspace_id: workspaceId,
        flow_id: flowId,
        artifact_key: artifactKey,
        version: version ?? null,
      }),
    getArtifactPreview: (
      workspaceId: string,
      flowId: string,
      artifactKey: string,
      version?: number
    ) =>
      rpc<ArtifactPreview>("get_artifact_preview", {
        workspace_id: workspaceId,
        flow_id: flowId,
        artifact_key: artifactKey,
        version: version ?? null,
      }),
    listApprovals: (flowId?: string) =>
      rpc<ApprovalRecord[]>("list_approvals", { flow_id: flowId ?? null }),
    submitApproval: (workspaceId: string, approvalId: string, verdict: ApprovalVerdict) =>
      rpc<ApprovalRecord>("submit_approval", {
        workspace_id: workspaceId,
        approval_id: approvalId,
        verdict,
      }),
    listReviewThreads: (flowId: string, artifactKey?: string) =>
      rpc<InlineCommentThread[]>("list_review_threads", {
        flow_id: flowId,
        artifact_key: artifactKey ?? null,
      }),
    resolveReviewThread: (workspaceId: string, flowId: string, threadId: string) =>
      rpc<InlineCommentThread>("resolve_review_thread", {
        workspace_id: workspaceId,
        flow_id: flowId,
        thread_id: threadId,
      }),
    reopenReviewThread: (workspaceId: string, flowId: string, threadId: string) =>
      rpc<InlineCommentThread>("reopen_review_thread", {
        workspace_id: workspaceId,
        flow_id: flowId,
        thread_id: threadId,
      }),
    replyReviewThread: (
      workspaceId: string,
      flowId: string,
      threadId: string,
      body: string,
      author?: string
    ) =>
      rpc<InlineCommentThread>("reply_review_thread", {
        workspace_id: workspaceId,
        flow_id: flowId,
        thread_id: threadId,
        author: author ?? "human",
        body,
      }),
    fsListDir: (path?: string, includeFiles = false, showHidden = false) =>
      rpc<FsDirListing>("fs_list_dir", {
        path: path ?? null,
        include_files: includeFiles,
        show_hidden: showHidden,
      }),
    fsReadFile: (path: string) => rpc<FsFileContent>("fs_read_file", { path }),
    fsSearchFiles: (rootPath: string, query = "", limit = 40) =>
      rpc<FsSearchHit[]>("fs_search_files", { root_path: rootPath, query, limit }),
    ptyOpen: (sessionId: string, cwd: string, cols = 80, rows = 24) =>
      rpc<PtyOpenResult>("pty_open", { session_id: sessionId, cwd, cols, rows }),
    ptyWrite: (sessionId: string, data: string) =>
      rpc<void>("pty_write", { session_id: sessionId, data }),
    ptyResize: (sessionId: string, cols: number, rows: number) =>
      rpc<void>("pty_resize", { session_id: sessionId, cols, rows }),
    ptyClose: (sessionId: string) => rpc<void>("pty_close", { session_id: sessionId }),
    ptyList: () => rpc<PtySessionSummary[]>("pty_list"),
    listPorts: (excludePort?: number) =>
      rpc<ListeningPort[]>(
        "ports_list",
        excludePort !== undefined ? { exclude_port: excludePort } : {}
      ),
    daemonStatus: () => rpc<DaemonStatusDto>("daemon_status"),
    daemonLogs: (tailLines = 200) => rpc<DaemonLogsDto>("daemon_logs", { tail_lines: tailLines }),
    listRuntimeConfigs: () => rpc<RuntimeView[]>("list_runtime_configs"),
    scanRuntime: (runtimeId: string) => rpc<RuntimeView>("scan_runtime", { runtime_id: runtimeId }),
    scanRuntimes: () => rpc<RuntimeView[]>("scan_local_runtimes"),
    probeRuntimes: () => rpc<RuntimeInfo[]>("probe_runtimes"),
    probeRuntimeCommands: (workspaceId: string, runtimeId: string, forceRefresh = false) =>
      rpc<RuntimeCommandsResult>("probe_runtime_commands", {
        workspace_id: workspaceId,
        runtime_id: runtimeId,
        force_refresh: forceRefresh,
      }),
    saveRuntimeConfig: (input: RuntimeConfigInput) =>
      rpc<RuntimeView>("save_runtime_config", { input }),
    listSharedSkills: () => rpc<SharedSkill[]>("list_shared_skills"),
    importSkillFromPath: (sourcePath: string) =>
      rpc<SharedSkill>("import_skill_from_path", { source_path: sourcePath }),
    saveSharedSkill: (input: SaveSharedSkillInput) =>
      rpc<SharedSkill>("save_shared_skill", { input }),
    deleteSharedSkill: (id: string) => rpc<void>("delete_shared_skill", { id }),
    scanLocalSkills: () => rpc<SharedSkill[]>("scan_local_skills"),
    listSharedMcps: () => rpc<SharedMcpServer[]>("list_shared_mcps"),
    saveSharedMcp: (input: SharedMcpInput) => rpc<SharedMcpServer>("save_shared_mcp", { input }),
    deleteSharedMcp: (id: string) => rpc<void>("delete_shared_mcp", { id }),
    testSharedMcp: (input: SharedMcpInput) => rpc<McpTestResult>("test_shared_mcp", { input }),
    scanLocalMcps: () => rpc<SharedMcpServer[]>("scan_local_mcps"),
    listAgents: () => rpc<AgentProfile[]>("list_agents"),
    saveAgent: (input: AgentProfileInput) => rpc<AgentProfile>("save_agent", { input }),
    deleteAgent: (id: string) => rpc<void>("delete_agent", { id }),
    resetBuiltinAgent: (id: string) => rpc<AgentProfile>("reset_builtin_agent", { id }),
    previewMergedAgentConfig: (workspaceId: string, agentId: string) =>
      rpc<MergedConfigPreview>("preview_merged_agent_config", {
        workspace_id: workspaceId,
        agent_id: agentId,
      }),
    listPlugins: () => rpc<PluginDescriptor[]>("list_plugins"),
    loadPlugin: (name: string) => rpc<PluginDescriptor[]>("load_plugin", { name }),
    unloadPlugin: (name: string) => rpc<PluginDescriptor[]>("unload_plugin", { name }),
    installPlugin: (sourceDir: string) =>
      rpc<PluginDescriptor[]>("install_plugin", { source_dir: sourceDir }),
    uninstallPlugin: (name: string) => rpc<PluginDescriptor[]>("uninstall_plugin", { name }),
    getSecurityPolicyStatus: () => rpc<SecurityPolicyStatus>("get_security_policy_status"),
    installPluginSpec: (req: InstallPluginRequest) =>
      rpc<InstallPluginResponse>("install_plugin_spec", { req }),
    verifyPluginsLock: () => rpc<void>("verify_plugins_lock"),
    listPluginExtensions: (pluginName?: string) =>
      rpc<PluginExtensionSnapshot[]>("list_plugin_extensions", {
        plugin_name: pluginName ?? null,
      }),
    listPluginCommands: () => rpc<IndexedCommand[]>("list_plugin_commands"),
    executePluginCommand: (input: ExecutePluginCommandInput) =>
      rpc<ExecutePluginCommandResult>("execute_plugin_command", { input }),
    listPluginUiSlots: (kind?: UiSlotKind) =>
      rpc<IndexedUiSlot[]>("list_plugin_ui_slots", kind ? { kind } : {}),
    renderPluginDeclarativeUi: (input: RenderPluginUiInput) =>
      rpc<Record<string, unknown>>("render_plugin_declarative_ui", { input }),
    invokePluginUiAction: (input: InvokePluginUiActionInput) =>
      rpc<InvokePluginUiActionResult>("invoke_plugin_ui_action", { input }),
    preparePluginUiEntry: (assetUrl: string) => api.preparePluginUiEntry(assetUrl, boundHostId),
    getPluginConfig: (pluginName: string) =>
      rpc<PluginConfigView>("get_plugin_config", { plugin_name: pluginName }),
    savePluginConfig: (input: SavePluginConfigInput) =>
      rpc<PluginConfigView>("save_plugin_config", { input }),
    listPluginBundles: () => rpc<SavedBundleRecord[]>("list_plugin_bundles"),
    exportPluginBundle: (input: ExportPluginBundleInput) =>
      rpc<ExportPluginBundleResult>("export_plugin_bundle", { input }),
    applyPluginBundle: (input: ApplyPluginBundleInput) =>
      rpc<BundleApplyOutcome>("apply_plugin_bundle", { input }),
    switchBundleProfile: (input: SwitchBundleProfileInput) =>
      rpc<BundleSwitchOutcome>("switch_bundle_profile", { input }),
    listChannelPlugins: () => rpc<ChannelPluginInfo[]>("channel_plugin_list"),
    listChannelAccounts: () => rpc<ChannelAccountRecord[]>("channel_account_list"),
    upsertChannelAccount: (input: UpsertChannelAccountInput) =>
      rpc<ChannelAccountRecord>(
        "channel_account_upsert",
        input as unknown as Record<string, unknown>
      ),
    removeChannelAccount: (accountId: string) =>
      rpc<void>("channel_account_remove", { account_id: accountId }),
    testChannelAccount: (accountId: string) =>
      rpc<ChannelAccountRecord>("channel_account_test", { account_id: accountId }),
    connectChannelAccount: (accountId: string) =>
      rpc<ChannelAccountRecord>("channel_account_connect", { account_id: accountId }),
    disconnectChannelAccount: (accountId: string) =>
      rpc<void>("channel_account_disconnect", { account_id: accountId }),
    listChannelPairings: (pendingOnly = false) =>
      rpc<ChannelPairingRecord[]>("channel_pairing_list", { pending_only: pendingOnly }),
    approveChannelPairing: (code: string) =>
      rpc<ChannelPairingRecord>("channel_pairing_approve", { code }),
    rejectChannelPairing: (code: string) =>
      rpc<ChannelPairingRecord>("channel_pairing_reject", { code }),
    installDaemonService: (dryRun = false) =>
      rpc<DaemonServiceInstallDto>("daemon_install_service", { dry_run: dryRun }),
    uninstallDaemonService: (dryRun = false) =>
      rpc<DaemonServiceInstallDto>("daemon_uninstall_service", { dry_run: dryRun }),
    listPromptTemplates: () => rpc<PromptTemplateItem[]>("list_prompt_templates"),
    savePromptTemplateOverride: (relPath: string, content: string) =>
      rpc<PromptTemplateItem>("save_prompt_template_override", { rel_path: relPath, content }),
    resetPromptTemplateOverride: (relPath: string) =>
      rpc<PromptTemplateItem>("reset_prompt_template_override", { rel_path: relPath }),
    listBots: (tag?: string, enabledOnly = false) =>
      rpc<BotSummaryRecord[]>("bot_list", { tag: tag ?? null, enabled_only: enabledOnly }),
    showBot: (botId: string) => rpc<BotDetailView>("bot_show", { bot_id: botId }),
    // 注意：protocol.rs 中 bot_create 直接平铺解析 CreateBotInput，不包裹 { input }
    createBot: (input: CreateBotInput) =>
      rpc<BotDetailView>("bot_create", input as unknown as Record<string, unknown>),
    updateBotConfig: (config: BotConfig) => rpc<BotDetailView>("bot_update", { config }),
    setBotEnabled: (botId: string, enabled: boolean) =>
      rpc<BotDetailView>("bot_set_enabled", { bot_id: botId, enabled }),
    deleteBot: (botId: string, purgeMemory = false) =>
      rpc<void>("bot_delete", { bot_id: botId, purge_memory: purgeMemory }),
    // 注意：protocol.rs 中 bot_chat 直接平铺解析 BotTurnRequest，不包裹 { req }
    sendBotMessage: (req: {
      bot_id: string;
      message: string;
      session_scope?: string;
      profile?: string | null;
      display_message?: string | null;
      target_host_id?: string | null;
    }) =>
      rpc<BotTurnResponse>("bot_chat", {
        ...req,
        session_scope: req.session_scope ?? "desktop:main",
      } as Record<string, unknown>),
    getBotToml: (botId: string) => rpc<BotTomlView>("bot_get_toml", { bot_id: botId }),
    updateBotToml: (botId: string, content: string) =>
      rpc<BotDetailView>("bot_update_toml", { bot_id: botId, content }),
    patchBot: (botId: string, key: string, value: string) =>
      rpc<BotDetailView>("bot_patch", { bot_id: botId, key, value }),
    setBotMode: (botId: string, input: UpdateBotModeInput) =>
      rpc<BotDetailView>("bot_mode_set", { bot_id: botId, ...input }),
    cloneBot: (srcBotId: string, newBotId: string, newName?: string) =>
      rpc<BotDetailView>("bot_clone", {
        src_bot_id: srcBotId,
        new_bot_id: newBotId,
        new_name: newName ?? null,
      }),
    bindBotWorkflow: (botId: string, binding: BotWorkflowBindingConfig) =>
      rpc<BotDetailView>("bot_bind_workflow", { bot_id: botId, binding }),
    unbindBotWorkflow: (botId: string, bindingId: string) =>
      rpc<BotDetailView>("bot_unbind_workflow", { bot_id: botId, binding_id: bindingId }),
    bindBotChannel: (
      botId: string,
      accountId: string,
      dmPolicy: DmPolicy = "pairing",
      groupPolicy: GroupAccessPolicy = "allowlist",
      isPrimary = false
    ) =>
      rpc<BotDetailView>("bot_bind_channel", {
        bot_id: botId,
        account_id: accountId,
        dm_policy: dmPolicy,
        group_policy: groupPolicy,
        is_primary: isPrimary,
      }),
    unbindBotChannel: (botId: string, accountId: string) =>
      rpc<BotDetailView>("bot_unbind_channel", { bot_id: botId, account_id: accountId }),
    listBotMemoryFiles: (botId: string) => rpc<string[]>("bot_memory_list", { bot_id: botId }),
    readBotMemoryFile: async (botId: string, file: string): Promise<string> => {
      const res = await rpc<{ bot_id: string; file: string; content: string }>("bot_memory_read", {
        bot_id: botId,
        file,
      });
      return res?.content ?? "";
    },
    writeBotMemoryFile: (botId: string, file: string, content: string) =>
      rpc<void>("bot_memory_write", { bot_id: botId, file, content }),
    runBotHeartbeat: (botId: string) =>
      rpc<HeartbeatRunResult>("bot_run_heartbeat", { bot_id: botId }),
    listBotAuditLogs: (botId: string, limit = 50) =>
      rpc<BotAuditLogRecord[]>("bot_audit_list", { bot_id: botId, limit }),
    optimizeWorkflowWithBot: (params: {
      botId: string;
      workflowId: string;
      instruction?: string | null;
      currentYamlOverride?: string | null;
      runtimeIdOverride?: string | null;
    }) =>
      rpc<WorkflowOptimizationReportDto>("bot_optimize_workflow", {
        bot_id: params.botId,
        workflow_id: params.workflowId,
        instruction: params.instruction ?? null,
        current_yaml_override: params.currentYamlOverride ?? null,
        runtime_id_override: params.runtimeIdOverride ?? null,
      }),
    listActionItems: (filter?: {
      status?: ActionItemStatus | null;
      owner_ref?: string | null;
      flow_id?: string | null;
      room_id?: string | null;
      active_only?: boolean;
    }) => rpc<ActionItemRecord[]>("action_list", (filter ?? {}) as Record<string, unknown>),
    addActionItem: (input: CreateActionItemInput) =>
      rpc<ActionItemRecord>("action_add", input as unknown as Record<string, unknown>),
    doneActionItem: (id: string, note?: string) =>
      rpc<ActionItemRecord>("action_done", { id, note: note ?? null }),
    listBotMessages: (botId: string, sessionScope = "desktop:main", limit = 200) =>
      rpc<BotMessageRecord[]>("bot_messages", {
        bot_id: botId,
        session_scope: sessionScope,
        limit,
      }),
    listBotSessionScopes: (botId: string) =>
      rpc<BotSessionScopeSummary[]>("bot_session_scopes", { bot_id: botId }),
    listRooms: (includeArchived = false) =>
      rpc<CollaborationRoomRecord[]>("room_list", { include_archived: includeArchived }),
    showRoom: (roomId: string) => rpc<RoomDetailView>("room_show", { room_id: roomId }),
    listRoomMessages: (roomId: string, limit = 50) =>
      rpc<RoomMessageRecord[]>("room_messages", { room_id: roomId, limit }),
    listWorkspaceWorktrees: (workspaceId: string) =>
      rpc<WorktreeInfo[]>("list_workspace_worktrees", { workspace_id: workspaceId }),
    mergeWorktree: (workspaceId: string, worktreePath: string, targetBranch: string) =>
      rpc<WorktreeMergeOutcome>("merge_worktree", {
        workspace_id: workspaceId,
        worktree_path: worktreePath,
        target_branch: targetBranch,
      }),
    removeWorktree: (workspaceId: string, worktreePath: string, force = false) =>
      rpc<void>("remove_worktree", {
        workspace_id: workspaceId,
        worktree_path: worktreePath,
        force,
      }),
    listWatchdogHealth: () => rpc<WatchdogHealthItem[]>("list_watchdog_health"),
    getMetricsSummary: (flowId?: string | null) =>
      rpc<FlowMetricsSummary>("get_metrics_summary", { flow_id: flowId ?? null }),
    getFleetAudit: (params?: {
      workspaceId?: string | null;
      workflowId?: string | null;
      modelId?: string | null;
      templateVersion?: string | null;
      category?: string | null;
    }) =>
      rpc<FleetAuditBundle>("get_fleet_audit", {
        workspace_id: params?.workspaceId ?? null,
        workflow_id: params?.workflowId ?? null,
        model_id: params?.modelId ?? null,
        template_version: params?.templateVersion ?? null,
        category: params?.category ?? null,
      }),
    listEvalCases: (workflowId?: string | null) =>
      rpc<EvalCaseRecord[]>("list_eval_cases", { workflow_id: workflowId ?? null }),
    runEvalSuite: (params?: {
      workspaceId?: string | null;
      workflowId?: string | null;
      candidateOverlayId?: string | null;
    }) =>
      rpc<EvalSuiteReport>("run_eval_suite", {
        workspace_id: params?.workspaceId ?? null,
        workflow_id: params?.workflowId ?? null,
        candidate_overlay_id: params?.candidateOverlayId ?? null,
      }),
    listRsiProposals: (params?: {
      flowId?: string | null;
      status?: string | null;
      limit?: number | null;
    }) =>
      rpc<RsiProposalRecord[]>("list_rsi_proposals", {
        flow_id: params?.flowId ?? null,
        status: params?.status ?? null,
        limit: params?.limit ?? null,
      }),
    transitionRsiProposal: (params: {
      workspaceId?: string | null;
      proposalId: string;
      action: "approve" | "reject" | "apply" | "rollback";
      reason?: string | null;
    }) =>
      rpc<RsiProposalRecord>("transition_rsi_proposal", {
        workspace_id: params.workspaceId ?? null,
        proposal_id: params.proposalId,
        action: params.action,
        reason: params.reason ?? null,
      }),
    exportEvalFromIncident: (params: { workspaceId?: string | null; incidentId: string }) =>
      rpc<EvalCaseRecord>("export_eval_from_incident", {
        workspace_id: params.workspaceId ?? null,
        incident_id: params.incidentId,
      }),
    replayFlow: (params: { workspaceId?: string | null; flowId: string }) =>
      rpc<FlowReplayReport>("replay_flow", {
        workspace_id: params.workspaceId ?? null,
        flow_id: params.flowId,
      }),
    listNotificationChannels: () => rpc<NotificationChannel[]>("list_notification_channels"),
    saveNotificationChannel: (input: NotificationChannelInput) =>
      rpc<NotificationChannel>("save_notification_channel", { input }),
    deleteNotificationChannel: (id: string) => rpc<void>("delete_notification_channel", { id }),
    testNotificationChannel: (id: string) =>
      rpc<NotificationTestResult>("test_notification_channel", { id }),
    listChannelContacts: (accountId?: string | null, limit = 50) =>
      rpc<ChannelContactRecord[]>("channel_contacts_list", {
        account_id: accountId ?? null,
        limit,
      }),
    validateWorkflowYaml: (yaml: string) =>
      rpc<WorkflowValidationResult>("validate_workflow_yaml", { yaml }),
    marketSearch: (query = "") => rpc<MarketEntry[]>("market_search", { query }),
    marketGetYaml: (id: string, version?: string) =>
      rpc<string>("market_get_yaml", { id, version: version ?? null }),
    marketGetLayout: (id: string, version?: string) =>
      rpc<string | null>("market_get_layout", { id, version: version ?? null }),
    marketPublishFromYaml: (
      id: string,
      name: string,
      version: string,
      description: string,
      tags: string[],
      workflowYaml: string,
      layoutJson?: string | null
    ) =>
      rpc<MarketEntry>("market_publish_from_yaml", {
        id,
        name,
        version,
        description,
        tags,
        workflow_yaml: workflowYaml,
        layout_json: layoutJson ?? null,
      }),
    assetMarketCatalog: (query = "") =>
      rpc<AssetMarketCatalog>("asset_market_catalog", { query }),
    updateNodeOverrides: (input: NodeOverrideInput) =>
      rpc<NodeRecord>("update_node_overrides", { input }),
    applyGraphPatchTx: (workspaceId: string, flowId: string, patch: GraphPatchTx) =>
      rpc<GraphPatchOutcome>("apply_graph_patch_tx", {
        workspace_id: workspaceId,
        flow_id: flowId,
        patch,
      }),
    updateFlowResilience: (
      workspaceId: string,
      flowId: string,
      autonomyProfile: AutonomyProfile,
      resilience: ResiliencePolicy
    ) =>
      rpc<FlowRecord>("update_flow_resilience", {
        workspace_id: workspaceId,
        flow_id: flowId,
        autonomy_profile: autonomyProfile,
        resilience,
      }),
    forkFlowFromNode: (workspaceId: string, request: TimeTravelForkRequest) =>
      rpc<TimeTravelForkOutcome>("fork_flow_from_node", {
        workspace_id: workspaceId,
        request,
      }),
    exportFlowAsPlaybook: (
      workspaceId: string,
      flowId: string,
      request: PlaybookExportRequest
    ) =>
      rpc<PlaybookExportResult>("export_flow_as_playbook", {
        workspace_id: workspaceId,
        flow_id: flowId,
        request,
      }),
    // 被控端远程访问与配对 RPC（protocol.rs 严格 deny_unknown_fields，仅传有效字段）
    remoteAccessStatus: () => rpc<RemoteAccessStatus>("remote_access_status", {}),
    remoteAccessConfigure: (input: RemoteAccessConfigureInput) =>
      rpc<RemoteAccessStatus>("remote_access_configure", input as unknown as Record<string, unknown>),
    remoteAccessCreatePairing: (ttlSecs?: number | null) =>
      rpc<PairingSession>(
        "remote_access_create_pairing",
        ttlSecs != null ? { ttl_secs: ttlSecs } : {}
      ),
    remoteAccessListDevices: () => rpc<PairedDevice[]>("remote_access_list_devices", {}),
    remoteAccessRevokeDevice: (deviceId: string) =>
      rpc<PairedDevice>("remote_access_revoke_device", { device_id: deviceId }),
    remoteAccessResetIdentity: () =>
      rpc<RemoteAccessStatus>("remote_access_reset_identity", {}),
  };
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
    flowId?: string
  ) =>
    isTauriEnv()
      ? call<FlowRecord>("start_flow", { workspaceId, workflowYaml, inputs, flowId })
      : mockBackend.startFlow(workspaceId, workflowYaml, inputs, flowId),
  /** 创建非工作流模式「普通对话」会话（直接透传给原生 Runtime，不注入 Agent / Skill / Hook / MCP） */
  startPlainChat: (workspaceId: string, runtimeId?: string, modelId?: string) =>
    isTauriEnv()
      ? call<FlowRecord>("start_plain_chat", {
          workspaceId,
          runtimeId: runtimeId ?? null,
          modelId: modelId ?? null,
        })
      : mockBackend.startPlainChat(workspaceId, runtimeId, modelId),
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
  interruptOrchestrator: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<string[]>("interrupt_orchestrator", { workspaceId, flowId })
      : mockBackend.interruptOrchestrator(workspaceId, flowId),
  revertOrchestratorTurn: (workspaceId: string, flowId: string, transcriptItemId: number) =>
    isTauriEnv()
      ? call<number>("revert_orchestrator_turn", { workspaceId, flowId, transcriptItemId })
      : mockBackend.revertOrchestratorTurn(workspaceId, flowId, transcriptItemId),
  clearOrchestratorSession: (workspaceId: string, flowId: string) =>
    isTauriEnv()
      ? call<TranscriptItemRecord>("clear_orchestrator_session", { workspaceId, flowId })
      : mockBackend.clearOrchestratorSession(workspaceId, flowId),
  forkOrchestratorTurn: (workspaceId: string, flowId: string, transcriptItemId: number) =>
    isTauriEnv()
      ? call<FlowRecord>("fork_orchestrator_turn", { workspaceId, flowId, transcriptItemId })
      : mockBackend.forkOrchestratorTurn(workspaceId, flowId, transcriptItemId),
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
  preparePluginUiEntry: (assetUrl: string, hostId?: HostId) => {
    const resolvedHostId = (hostId ?? LOCAL_HOST_ID).trim();
    if (!resolvedHostId) {
      return Promise.reject(new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: 无效的 hostId`));
    }
    return call<[id: string, proof: string]>("prepare_plugin_ui_entry", {
      assetUrl,
      hostId: resolvedHostId,
    });
  },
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

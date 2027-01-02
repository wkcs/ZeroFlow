import {
  HOST_ERROR_CODES,
  type AgentProfile,
  AgentProfileInput,
  AgentSessionRecord,
  ApprovalRecord,
  ApprovalVerdict,
  ApplyPluginBundleInput,
  ArtifactPreview,
  ArtifactVersionRecord,
  AssetMarketCatalog,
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
  DaemonLogsDto,
  DaemonServiceInstallDto,
  DaemonStatusDto,
  HostId,
  ListeningPort,
  PairedDevice,
  PairingSession,
  PtySessionSummary,
  RemoteAccessConfigureInput,
  RemoteAccessStatus,
  DmPolicy,
  GroupAccessPolicy,
  HeartbeatRunResult,
  RoomDetailView,
  RoomMessageRecord,
  UpdateBotModeInput,
  UpsertChannelAccountInput,
  WorkflowOptimizationReportDto,
  AutonomyProfile,
  ChatAttachmentPreview,
  ChatAttachmentUpload,
  EvalCaseRecord,
  EvalSuiteReport,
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
  PermissionReplyDecision,
  PlaybookExportRequest,
  PlaybookExportResult,
  PluginConfigView,
  PluginDescriptor,
  PluginExtensionSnapshot,
  PromptTemplateItem,
  QueueDeliveryMode,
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
  SideQuestionOutcome,
  SideQuestionTurn,
  PtyOpenResult,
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


export function createHostApi(
  hostId: HostId,
  hostRpcFn: <T>(hostId: HostId, method: string, params?: Record<string, unknown>) => Promise<T>,
  preparePluginUiEntryFn: (assetUrl: string, hostId?: HostId) => Promise<[id: string, proof: string]>
) {
  const boundHostId = hostId.trim();
  if (!boundHostId) {
    throw new Error(`${HOST_ERROR_CODES.HOST_OFFLINE}: api.forHost 必须传入有效 hostId`);
  }
  const rpc = <T>(method: string, params: Record<string, unknown> = {}) =>
    hostRpcFn<T>(boundHostId, method, params);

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
      flowId?: string,
      worktree?: SessionWorktreeLaunchOption | null
    ) =>
      rpc<FlowRecord>("start_flow", {
        workspace_id: workspaceId,
        workflow_yaml: workflowYaml,
        inputs,
        flow_id: flowId ?? null,
        worktree: worktree ?? null,
      }),
    startPlainChat: (
      workspaceId: string,
      runtimeId?: string,
      modelId?: string,
      worktree?: SessionWorktreeLaunchOption | null
    ) =>
      rpc<FlowRecord>("start_plain_chat", {
        workspace_id: workspaceId,
        runtime_id: runtimeId ?? null,
        model_id: modelId ?? null,
        worktree: worktree ?? null,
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
    interruptOrchestrator: (workspaceId: string, flowId: string, force?: boolean) =>
      rpc<string[]>("interrupt_orchestrator", {
        workspace_id: workspaceId,
        flow_id: flowId,
        force: force ?? false,
      }),
    updateFlowRuntimeOptions: (input: UpdateFlowRuntimeOptionsInput) => {
      const normalized = normalizeUpdateFlowRuntimeOptionsInput(input);
      return rpc<FlowRuntimeOptionsResult>(
        "update_flow_runtime_options",
        normalized as unknown as Record<string, unknown>
      );
    },
    listModelOptionPreferences: (runtimeId?: string | null) =>
      rpc<ModelOptionPreferenceRecord[]>("list_model_option_preferences", {
        runtime_id: runtimeId ?? null,
      }),
    respondRuntimePermission: (
      flowId: string,
      approvalId: string,
      decision: PermissionReplyDecision,
      feedback?: string | null
    ) =>
      rpc<RespondRuntimePermissionResult>("respond_runtime_permission", {
        flow_id: flowId,
        approval_id: approvalId,
        decision,
        feedback: feedback ?? null,
      }),
    listSubagentRuns: (flowId: string) =>
      rpc<SubagentRunRecord[]>("list_subagent_runs", { flow_id: flowId }),
    getSubagentTranscript: (flowId: string, subagentId: string) =>
      rpc<TranscriptItemRecord[]>("get_subagent_transcript", {
        flow_id: flowId,
        subagent_id: subagentId,
      }),
    stopSubagent: (flowId: string, subagentId: string) =>
      rpc<void>("stop_subagent", {
        flow_id: flowId,
        subagent_id: subagentId,
      }),
    getFlowRuntimeV3State: (flowId: string) =>
      rpc<FlowRuntimeV3State>("get_flow_runtime_v3_state", { flow_id: flowId }),
    compactOrchestratorSession: (flowId: string, instructions?: string | null) =>
      rpc<void>("compact_orchestrator_session", {
        flow_id: flowId,
        instructions: instructions ?? null,
      }),
    setOrchestratorAutoCompaction: (flowId: string, enabled: boolean) =>
      rpc<void>("set_orchestrator_auto_compaction", {
        flow_id: flowId,
        enabled,
      }),
    rewindOrchestratorTurnV3: (
      flowId: string,
      targetTranscriptId: number,
      revertFiles = false,
      action: RewindAction = "apply"
    ) =>
      rpc<RewindOrchestratorOutcome>("rewind_orchestrator_turn_v3", {
        flow_id: flowId,
        target_transcript_id: targetTranscriptId,
        revert_files: revertFiles,
        action,
      }),
    askSideQuestion: (flowId: string, question: string, history?: SideQuestionTurn[]) =>
      rpc<SideQuestionOutcome>("ask_side_question", {
        flow_id: flowId,
        question,
        history: history ?? [],
      }),
    enqueueNativeFollowup: (
      flowId: string,
      message: string,
      attachments?: ChatAttachmentUpload[]
    ) =>
      rpc<void>("enqueue_native_followup", {
        flow_id: flowId,
        message,
        attachments: attachments ?? [],
      }),
    configureNativeQueue: (
      flowId: string,
      steeringMode?: QueueDeliveryMode | null,
      followupMode?: QueueDeliveryMode | null,
      clear = false
    ) =>
      rpc<void>("configure_native_queue", {
        flow_id: flowId,
        steering_mode: steeringMode ?? null,
        followup_mode: followupMode ?? null,
        clear,
      }),
    getSessionTurnDiffs: (flowId: string) =>
      rpc<TurnDiffRecord[]>("get_session_turn_diffs", { flow_id: flowId }),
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
    forkOrchestratorTurn: (
      workspaceId: string,
      flowId: string,
      transcriptItemId: number,
      newTitle?: string | null
    ) =>
      rpc<FlowRecord>("fork_orchestrator_turn", {
        workspace_id: workspaceId,
        flow_id: flowId,
        transcript_item_id: transcriptItemId,
        ...(newTitle ? { new_title: newTitle } : {}),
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
    preparePluginUiEntry: (assetUrl: string) => preparePluginUiEntryFn(assetUrl, boundHostId),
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
    listAllWorktrees: (workspaceId?: string | null, includeExternal = true) =>
      rpc<WorktreeInfo[]>("list_all_worktrees", {
        workspace_id: workspaceId ?? null,
        include_external: includeExternal,
      }),
    listWorkspaceBranches: (workspaceId: string) =>
      rpc<WorkspaceBranchSnapshot>("list_workspace_branches", {
        workspace_id: workspaceId,
      }),
    switchWorkspaceBranch: (workspaceId: string, branch: string, createNew = false) =>
      rpc<{ branch: string }>("switch_workspace_branch", {
        workspace_id: workspaceId,
        branch,
        create_new: createNew,
      }),
    createWorktree: (workspaceId: string, spec: WorktreeCreateSpec) =>
      rpc<WorktreeCreateResult>("create_worktree", { workspace_id: workspaceId, spec }),
    inspectWorktree: (workspaceId: string, worktreePath: string) =>
      rpc<WorktreeInspection>("inspect_worktree", {
        workspace_id: workspaceId,
        worktree_path: worktreePath,
      }),
    removeWorktreeSafe: (
      workspaceId: string,
      worktreePath: string,
      branchAction: WorktreeBranchAction,
      forceRemoveDir = false
    ) =>
      rpc<WorktreeRemoveResult>("remove_worktree_safe", {
        workspace_id: workspaceId,
        worktree_path: worktreePath,
        branch_action: branchAction,
        force_remove_dir: forceRemoveDir,
      }),
    batchRemoveWorktrees: (items: BatchWorktreeRemoveItem[]) =>
      rpc<BatchWorktreeRemoveResult>("batch_remove_worktrees", { items }),
    recreateSessionWorktree: (
      workspaceId: string,
      flowId: string,
      mode: WorktreeRecreateMode
    ) =>
      rpc<FlowRecord>("recreate_session_worktree", {
        workspace_id: workspaceId,
        flow_id: flowId,
        mode,
      }),
    retryWorktreeSetup: (workspaceId: string, worktreePath: string) =>
      rpc<WorktreeSetupState>("retry_worktree_setup", {
        workspace_id: workspaceId,
        worktree_path: worktreePath,
      }),
    getWorktreeSetupLog: (worktreePath: string) =>
      rpc<WorktreeSetupState>("get_worktree_setup_log", {
        worktree_path: worktreePath,
      }),
    getWorkspaceWorktreeConfig: (workspaceId: string) =>
      rpc<WorkspaceWorktreeConfig>("get_workspace_worktree_config", {
        workspace_id: workspaceId,
      }),
    saveWorkspaceWorktreeConfig: (
      workspaceId: string,
      config: WorkspaceWorktreeConfig
    ) =>
      rpc<WorkspaceWorktreeConfig>("save_workspace_worktree_config", {
        workspace_id: workspaceId,
        config,
      }),
    getWorktreeGlobalSettings: () =>
      rpc<WorktreeGlobalSettings>("get_worktree_global_settings"),
    saveWorktreeGlobalSettings: (settings: WorktreeGlobalSettings) =>
      rpc<WorktreeGlobalSettings>("save_worktree_global_settings", { settings }),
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
    getUsageSummary: (query: UsageSummaryQuery) =>
      rpc<UsageSummaryPayload>("get_usage_summary", { query }),
    getUsageStatus: () => rpc<UsageStatusPayload>("get_usage_status"),
    triggerUsageScan: (runtimeId?: string | null, fullRebuild = false) =>
      rpc<UsageStatusPayload>("trigger_usage_scan", {
        runtime_id: runtimeId ?? null,
        full_rebuild: fullRebuild,
      }),
    saveUsageSettings: (settings: UsageSettings) =>
      rpc<UsageStatusPayload>("save_usage_settings", { settings }),
    exportUsageData: (format: ExportFormat, query: UsageSummaryQuery) =>
      rpc<string>("export_usage_data", { format, query }),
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


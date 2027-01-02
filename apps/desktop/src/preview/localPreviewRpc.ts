import { mockBackend } from "./mockBackend";
import { mockBotBackend } from "./mockBotBackend";
import { mockHostBackend, type LocalRpcDelegate } from "./mockHostBackend";
import {
  LOCAL_HOST_ID,
  AgentProfileInput,
  ApprovalVerdict,
  ApplyPluginBundleInput,
  BotConfig,
  BotWorkflowBindingConfig,
  CreateActionItemInput,
  CreateBotInput,
  DmPolicy,
  GroupAccessPolicy,
  UpdateBotModeInput,
  UpsertChannelAccountInput,
  AutonomyProfile,
  ChatAttachmentUpload,
  ExportFormat,
  ExportPluginBundleInput,
  GraphPatchTx,
  HandoffStrategy,
  ExecutePluginCommandInput,
  InstallPluginRequest,
  InvokePluginUiActionInput,
  SwitchBundleProfileInput,
  NodeOverrideInput,
  NotificationChannelInput,
  PermissionReplyDecision,
  PlaybookExportRequest,
  QueueDeliveryMode,
  RenderPluginUiInput,
  ResiliencePolicy,
  RewindAction,
  RuntimeConfigInput,
  SavePluginConfigInput,
  SaveSharedSkillInput,
  SharedMcpInput,
  SideQuestionTurn,
  TimeTravelForkRequest,
  UiSlotKind,
  UpdateFlowRuntimeOptionsInput,
  UsageSettings,
  UsageSummaryQuery,
  BatchWorktreeRemoveItem,
  SessionWorktreeLaunchOption,
  WorktreeBranchAction,
  WorktreeCreateSpec,
  WorktreeGlobalSettings,
  WorktreeRecreateMode,
  WorkspaceConfigInput,
  WorkspaceWorktreeConfig,
} from "../types";


export const localPreviewRpcDelegate: LocalRpcDelegate = async (method, params) => {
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
        typeof params.flow_id === "string" ? params.flow_id : undefined,
        (params.worktree as SessionWorktreeLaunchOption | null | undefined) ?? null
      );
    case "start_plain_chat":
      return mockBackend.startPlainChat(
        String(params.workspace_id ?? ""),
        typeof params.runtime_id === "string" ? params.runtime_id : undefined,
        typeof params.model_id === "string" ? params.model_id : undefined,
        (params.worktree as SessionWorktreeLaunchOption | null | undefined) ?? null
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
        String(params.flow_id ?? ""),
        Boolean(params.force)
      );
    case "update_flow_runtime_options": {
      const target =
        typeof params.flow_id !== "string" &&
        params.input &&
        typeof params.input === "object"
          ? (params.input as UpdateFlowRuntimeOptionsInput)
          : (params as unknown as UpdateFlowRuntimeOptionsInput);
      return mockBackend.updateFlowRuntimeOptions(target);
    }
    case "list_model_option_preferences":
      return mockBackend.listModelOptionPreferences(
        typeof params.runtime_id === "string" ? params.runtime_id : null
      );
    case "respond_runtime_permission":
      return mockBackend.respondRuntimePermission(
        String(params.flow_id ?? ""),
        String(params.approval_id ?? ""),
        params.decision as PermissionReplyDecision,
        typeof params.feedback === "string" ? params.feedback : null
      );
    case "list_subagent_runs":
      return mockBackend.listSubagentRuns(String(params.flow_id ?? ""));
    case "get_subagent_transcript":
      return mockBackend.getSubagentTranscript(
        String(params.flow_id ?? ""),
        String(params.subagent_id ?? "")
      );
    case "stop_subagent":
      return mockBackend.stopSubagent(
        String(params.flow_id ?? ""),
        String(params.subagent_id ?? "")
      );
    case "get_flow_runtime_v3_state":
      return mockBackend.getFlowRuntimeV3State(String(params.flow_id ?? ""));
    case "compact_orchestrator_session":
      return mockBackend.compactOrchestratorSession(
        String(params.flow_id ?? ""),
        typeof params.instructions === "string" ? params.instructions : null
      );
    case "set_orchestrator_auto_compaction":
      return mockBackend.setOrchestratorAutoCompaction(
        String(params.flow_id ?? ""),
        Boolean(params.enabled)
      );
    case "rewind_orchestrator_turn_v3":
      return mockBackend.rewindOrchestratorTurnV3(
        String(params.flow_id ?? ""),
        Number(params.target_transcript_id ?? params.transcript_item_id ?? 0),
        Boolean(params.revert_files),
        (typeof params.action === "string" ? params.action : "apply") as RewindAction
      );
    case "ask_side_question":
      return mockBackend.askSideQuestion(
        String(params.flow_id ?? ""),
        String(params.question ?? ""),
        Array.isArray(params.history) ? (params.history as SideQuestionTurn[]) : []
      );
    case "enqueue_native_followup":
      return mockBackend.enqueueNativeFollowup(
        String(params.flow_id ?? ""),
        String(params.message ?? ""),
        Array.isArray(params.attachments) ? (params.attachments as ChatAttachmentUpload[]) : []
      );
    case "configure_native_queue":
      return mockBackend.configureNativeQueue(
        String(params.flow_id ?? ""),
        typeof params.steering_mode === "string"
          ? (params.steering_mode as QueueDeliveryMode)
          : null,
        typeof params.followup_mode === "string"
          ? (params.followup_mode as QueueDeliveryMode)
          : null,
        Boolean(params.clear)
      );
    case "get_session_turn_diffs":
      return mockBackend.getSessionTurnDiffs(String(params.flow_id ?? ""));
    case "revert_orchestrator_turn":
      return mockBackend.revertOrchestratorTurn(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        Number(params.transcript_item_id ?? 0)
      );
    case "clear_orchestrator_session":
      return mockBackend.clearOrchestratorSession(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? "")
      );
    case "fork_orchestrator_turn":
      return mockBackend.forkOrchestratorTurn(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        Number(params.transcript_item_id ?? 0),
        typeof params.new_title === "string" ? params.new_title : null
      );
    case "send_orchestrator_followup":
      return mockBackend.sendOrchestratorFollowup(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.message ?? ""),
        Array.isArray(params.attachments) ? (params.attachments as ChatAttachmentUpload[]) : []
      );
    case "list_transcripts":
      return mockBackend.listTranscripts(
        String(params.flow_id ?? ""),
        typeof params.channel === "string" ? params.channel : undefined,
        typeof params.node_key === "string" ? params.node_key : undefined
      );
    case "list_artifacts":
      return mockBackend.listArtifacts(String(params.flow_id ?? ""));
    case "get_artifact_diff":
      return mockBackend.getArtifactDiff();
    case "get_artifact_content":
      return mockBackend.getArtifactContent(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.artifact_key ?? ""),
        typeof params.version === "number" ? params.version : undefined
      );
    case "get_artifact_preview":
      return mockBackend.getArtifactPreview(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.artifact_key ?? ""),
        typeof params.version === "number" ? params.version : undefined
      );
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
    case "list_review_threads":
      return mockBackend.listReviewThreads(
        String(params.flow_id ?? ""),
        typeof params.artifact_key === "string" ? params.artifact_key : undefined
      );
    case "resolve_review_thread":
      return mockBackend.resolveReviewThread(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.thread_id ?? "")
      );
    case "reopen_review_thread":
      return mockBackend.reopenReviewThread(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.thread_id ?? "")
      );
    case "reply_review_thread":
      return mockBackend.replyReviewThread(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        String(params.thread_id ?? ""),
        String(params.body ?? ""),
        typeof params.author === "string" ? params.author : "human"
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
    case "list_all_worktrees":
      return mockBackend.listAllWorktrees(
        typeof params.workspace_id === "string" ? params.workspace_id : null,
        params.include_external !== false
      );
    case "list_workspace_branches":
      return mockBackend.listWorkspaceBranches(String(params.workspace_id ?? ""));
    case "switch_workspace_branch":
      return mockBackend.switchWorkspaceBranch(
        String(params.workspace_id ?? ""),
        String(params.branch ?? ""),
        Boolean(params.create_new)
      );
    case "create_worktree":
      return mockBackend.createWorktree(
        String(params.workspace_id ?? ""),
        (params.spec as WorktreeCreateSpec) ?? {}
      );
    case "inspect_worktree":
      return mockBackend.inspectWorktree(
        String(params.workspace_id ?? ""),
        String(params.worktree_path ?? "")
      );
    case "remove_worktree_safe":
      return mockBackend.removeWorktreeSafe(
        String(params.workspace_id ?? ""),
        String(params.worktree_path ?? ""),
        params.branch_action as WorktreeBranchAction,
        Boolean(params.force_remove_dir)
      );
    case "batch_remove_worktrees":
      return mockBackend.batchRemoveWorktrees(
        (params.items as BatchWorktreeRemoveItem[]) ?? []
      );
    case "recreate_session_worktree":
      return mockBackend.recreateSessionWorktree(
        String(params.workspace_id ?? ""),
        String(params.flow_id ?? ""),
        params.mode as WorktreeRecreateMode
      );
    case "retry_worktree_setup":
      return mockBackend.retryWorktreeSetup(
        String(params.workspace_id ?? ""),
        String(params.worktree_path ?? "")
      );
    case "get_worktree_setup_log":
      return mockBackend.getWorktreeSetupLog(String(params.worktree_path ?? ""));
    case "get_workspace_worktree_config":
      return mockBackend.getWorkspaceWorktreeConfig(String(params.workspace_id ?? ""));
    case "save_workspace_worktree_config":
      return mockBackend.saveWorkspaceWorktreeConfig(
        String(params.workspace_id ?? ""),
        params.config as WorkspaceWorktreeConfig
      );
    case "get_worktree_global_settings":
      return mockBackend.getWorktreeGlobalSettings();
    case "save_worktree_global_settings":
      return mockBackend.saveWorktreeGlobalSettings(
        params.settings as WorktreeGlobalSettings
      );
    case "open_path_in_file_manager":
      return mockBackend.openPathInFileManager(String(params.path ?? ""));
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
    case "get_usage_summary":
      return mockBackend.getUsageSummary(params.query as UsageSummaryQuery);
    case "get_usage_status":
      return mockBackend.getUsageStatus();
    case "trigger_usage_scan":
      return mockBackend.triggerUsageScan(
        typeof params.runtime_id === "string" ? params.runtime_id : null,
        Boolean(params.full_rebuild)
      );
    case "save_usage_settings":
      return mockBackend.saveUsageSettings(params.settings as UsageSettings);
    case "export_usage_data":
      return mockBackend.exportUsageData(
        params.format as ExportFormat,
        params.query as UsageSummaryQuery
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

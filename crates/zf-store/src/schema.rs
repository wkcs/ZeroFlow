//! SQLite WAL 模式持久化表结构定义。

pub const INIT_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS workspaces (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    root_path TEXT NOT NULL UNIQUE,
    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
    default_model TEXT,
    default_reasoning_effort TEXT,
    max_concurrency INTEGER NOT NULL DEFAULT 3,
    skills_json TEXT NOT NULL DEFAULT '[]',
    mcps_json TEXT NOT NULL DEFAULT '["zeroflow-ui"]',
    hooks_json TEXT NOT NULL DEFAULT '[]',
    cli_tools_json TEXT NOT NULL DEFAULT '["zf"]',
    env_json TEXT NOT NULL DEFAULT '{}',
    worktree_config_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS runtime_configs (
    runtime_id TEXT PRIMARY KEY,
    display_name TEXT NOT NULL,
    adapter_id TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    binary_path TEXT,
    default_model TEXT,
    default_reasoning_effort TEXT,
    env_json TEXT NOT NULL DEFAULT '{}',
    extra_args_json TEXT NOT NULL DEFAULT '[]',
    last_scanned_at TEXT,
    cached_scan_json TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS asset_plugins (
    plugin_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    publisher TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    origin TEXT NOT NULL DEFAULT 'imported',
    enabled INTEGER NOT NULL DEFAULT 1,
    install_dir TEXT NOT NULL,
    archive_path TEXT,
    blake3 TEXT NOT NULL DEFAULT '',
    signed INTEGER NOT NULL DEFAULT 0,
    manifest_json TEXT NOT NULL DEFAULT '{}',
    installed_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agents (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    role_kind TEXT NOT NULL DEFAULT 'executor',
    source TEXT NOT NULL DEFAULT 'custom',
    plugin_id TEXT,
    readonly INTEGER NOT NULL DEFAULT 0,
    runtime_id TEXT,
    model_id TEXT,
    reasoning_effort TEXT,
    skills_json TEXT NOT NULL DEFAULT '[]',
    mcps_json TEXT NOT NULL DEFAULT '[]',
    hooks_json TEXT NOT NULL DEFAULT '[]',
    cli_tools_json TEXT NOT NULL DEFAULT '[]',
    tools_policy_json TEXT NOT NULL DEFAULT '{}',
    env_json TEXT NOT NULL DEFAULT '{}',
    system_prompt TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS shared_skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    source TEXT NOT NULL DEFAULT 'custom',
    plugin_id TEXT,
    source_path TEXT,
    content_md TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS shared_mcps (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    transport TEXT NOT NULL DEFAULT 'stdio',
    command TEXT,
    args_json TEXT NOT NULL DEFAULT '[]',
    url TEXT,
    headers_json TEXT NOT NULL DEFAULT '{}',
    env_json TEXT NOT NULL DEFAULT '{}',
    source TEXT NOT NULL DEFAULT 'custom',
    plugin_id TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS flows (
    flow_id TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    workflow_name TEXT NOT NULL,
    workflow_version TEXT NOT NULL,
    status TEXT NOT NULL,
    workflow_yaml TEXT NOT NULL,
    inputs_json TEXT NOT NULL,
    session_title TEXT,
    orchestrator_session_id TEXT,
    active_node_key TEXT,
    total_reworks INTEGER NOT NULL DEFAULT 0,
    total_human_turns INTEGER NOT NULL DEFAULT 0,
    worktree_path TEXT,
    worktree_branch TEXT,
    worktree_base TEXT,
    worktree_state TEXT,
    permission_mode TEXT,
    interaction_mode TEXT NOT NULL DEFAULT 'default',
    reasoning_effort TEXT,
    extra_options_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    FOREIGN KEY(workspace_id) REFERENCES workspaces(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS flow_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    event_type TEXT NOT NULL,
    actor TEXT NOT NULL,
    node_key TEXT,
    step_key TEXT,
    payload_json TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_flow_events_flow ON flow_events(flow_id, seq);

CREATE TABLE IF NOT EXISTS node_instances (
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    parent_node_key TEXT,
    node_id TEXT NOT NULL,
    title TEXT NOT NULL,
    dir_rel_path TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'task',
    is_dynamic INTEGER NOT NULL DEFAULT 0,
    mode TEXT NOT NULL DEFAULT 'task',
    status TEXT NOT NULL,
    depends_on_json TEXT NOT NULL,
    outputs_json TEXT NOT NULL DEFAULT '[]',
    active_output TEXT,
    agent_id TEXT,
    runtime_id TEXT,
    model_id TEXT,
    resume_session_id TEXT,
    last_summary TEXT,
    task_inputs_json TEXT,
    attempts INTEGER NOT NULL DEFAULT 0,
    rework_count INTEGER NOT NULL DEFAULT 0,
    review_rework_count INTEGER NOT NULL DEFAULT 0,
    human_turns INTEGER NOT NULL DEFAULT 0,
    started_at TEXT,
    finished_at TEXT,
    PRIMARY KEY(flow_id, node_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS flow_edges (
    flow_id TEXT NOT NULL,
    edge_id TEXT NOT NULL,
    scope_node_key TEXT,
    source_key TEXT NOT NULL,
    source_output TEXT NOT NULL DEFAULT 'next',
    target_key TEXT NOT NULL,
    label TEXT,
    active INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY(flow_id, edge_id),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_flow_edges_flow ON flow_edges(flow_id, scope_node_key);

CREATE TABLE IF NOT EXISTS artifact_versions (
    flow_id TEXT NOT NULL,
    artifact_key TEXT NOT NULL,
    version INTEGER NOT NULL,
    node_key TEXT NOT NULL,
    step_key TEXT,
    name TEXT NOT NULL,
    artifact_type TEXT NOT NULL,
    relative_path TEXT NOT NULL,
    blake3 TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    mime TEXT NOT NULL,
    git_checkpoint_ref TEXT,
    changed_files_json TEXT NOT NULL,
    registered_by TEXT NOT NULL,
    metadata_json TEXT NOT NULL,
    produced_by_span_id TEXT,
    derived_from_json TEXT NOT NULL DEFAULT '[]',
    template_version TEXT,
    model_id TEXT,
    active_lesson_ids_json TEXT NOT NULL DEFAULT '[]',
    stale INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, artifact_key, version),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS file_baselines (
    flow_id TEXT NOT NULL,
    rel_path TEXT NOT NULL,
    blake3 TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, rel_path),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS approvals (
    approval_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    step_key TEXT,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    verdict_json TEXT,
    resume_session_id TEXT,
    created_at TEXT NOT NULL,
    resolved_at TEXT,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS review_threads (
    thread_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    artifact_key TEXT NOT NULL,
    patchset_version INTEGER NOT NULL,
    file_path TEXT NOT NULL,
    side TEXT NOT NULL,
    line_start INTEGER NOT NULL,
    line_end INTEGER NOT NULL,
    quoted_snippet TEXT NOT NULL,
    severity TEXT NOT NULL,
    status TEXT NOT NULL,
    comments_json TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS orchestrator_notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    note TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS transcript_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    channel TEXT NOT NULL,
    node_key TEXT,
    step_key TEXT,
    attempt INTEGER NOT NULL DEFAULT 1,
    role TEXT NOT NULL,
    runtime_id TEXT,
    model_id TEXT,
    content TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_transcript_flow ON transcript_items(flow_id, channel, id);

CREATE TABLE IF NOT EXISTS node_reports (
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    parent_orchestrator TEXT NOT NULL,
    output TEXT NOT NULL,
    summary TEXT NOT NULL,
    artifacts_json TEXT NOT NULL DEFAULT '[]',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    reported_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, node_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS node_blocks (
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    parent_orchestrator TEXT NOT NULL,
    reason TEXT NOT NULL,
    source TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    blocked_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, node_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS agent_sessions (
    run_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    role TEXT NOT NULL,
    title TEXT NOT NULL,
    agent_id TEXT,
    runtime_id TEXT NOT NULL,
    model_id TEXT,
    dispatched_by_run_id TEXT,
    dispatched_by_node_key TEXT,
    dispatched_by_session_id TEXT,
    vendor_session_id TEXT,
    status TEXT NOT NULL,
    brief TEXT NOT NULL DEFAULT '',
    last_summary TEXT,
    parent_notified INTEGER NOT NULL DEFAULT 0,
    attempt INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    finished_at TEXT,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_agent_sessions_flow ON agent_sessions(flow_id, created_at);
CREATE INDEX IF NOT EXISTS idx_agent_sessions_vendor ON agent_sessions(flow_id, vendor_session_id);

CREATE TABLE IF NOT EXISTS agent_messages (
    message_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    from_run_id TEXT,
    from_node_key TEXT NOT NULL,
    to_run_id TEXT NOT NULL,
    to_node_key TEXT NOT NULL,
    to_vendor_session_id TEXT,
    kind TEXT NOT NULL,
    output TEXT,
    content TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    delivery_status TEXT NOT NULL,
    created_at TEXT NOT NULL,
    delivered_at TEXT,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_agent_messages_flow ON agent_messages(flow_id, created_at);
CREATE INDEX IF NOT EXISTS idx_agent_messages_to ON agent_messages(to_run_id, created_at);

CREATE TABLE IF NOT EXISTS node_metrics (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    node_key TEXT NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 1,
    runtime_id TEXT NOT NULL,
    model_id TEXT,
    status TEXT NOT NULL,
    duration_ms INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    tokens_estimated INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0.0,
    retry_count INTEGER NOT NULL DEFAULT 0,
    fallback_used INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_node_metrics_flow ON node_metrics(flow_id, created_at);

CREATE TABLE IF NOT EXISTS notification_channels (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    channel_account_id TEXT NOT NULL DEFAULT '',
    target_id TEXT NOT NULL DEFAULT '',
    target_label TEXT,
    webhook_url TEXT NOT NULL DEFAULT '',
    secret TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    events_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS flow_ledger_entries (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    node_key TEXT,
    attempt INTEGER NOT NULL DEFAULT 1,
    kind TEXT NOT NULL,
    actor TEXT NOT NULL,
    summary TEXT NOT NULL,
    detail TEXT,
    evidence_ref TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_flow_ledger_flow ON flow_ledger_entries(flow_id, id);

CREATE TABLE IF NOT EXISTS context_checkpoints (
    checkpoint_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    node_key TEXT,
    trigger TEXT NOT NULL,
    summary TEXT NOT NULL,
    next_action_json TEXT NOT NULL,
    snapshot_json TEXT NOT NULL,
    handoff_md TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_context_checkpoints_flow ON context_checkpoints(flow_id, created_at);

CREATE TABLE IF NOT EXISTS dev_trace_spans (
    span_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    node_key TEXT,
    agent_run_id TEXT,
    attempt INTEGER NOT NULL DEFAULT 1,
    span_kind TEXT NOT NULL,
    name TEXT NOT NULL,
    status TEXT NOT NULL,
    runtime_id TEXT,
    model_id TEXT,
    prompt_hash TEXT,
    skills_json TEXT NOT NULL DEFAULT '[]',
    duration_ms INTEGER NOT NULL DEFAULT 0,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    tokens_estimated INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0.0,
    input_summary TEXT,
    output_summary TEXT,
    error_message TEXT,
    evidence_json TEXT NOT NULL DEFAULT '{}',
    template_version TEXT,
    active_lesson_ids_json TEXT NOT NULL DEFAULT '[]',
    prompt_blob_hash TEXT,
    user_prompt_blob_hash TEXT,
    error_fingerprint TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_dev_trace_spans_flow ON dev_trace_spans(flow_id, started_at);
CREATE INDEX IF NOT EXISTS idx_dev_trace_spans_node ON dev_trace_spans(flow_id, node_key, span_kind);

CREATE TABLE IF NOT EXISTS incidents (
    incident_id      TEXT PRIMARY KEY,
    flow_id          TEXT NOT NULL,
    workspace_id     TEXT NOT NULL,
    workflow_id      TEXT NOT NULL,
    node_key         TEXT,
    span_id          TEXT,
    artifact_key     TEXT,
    artifact_version INTEGER,
    category         TEXT NOT NULL,
    code             TEXT NOT NULL,
    severity         TEXT NOT NULL,
    summary          TEXT NOT NULL,
    evidence_json    TEXT NOT NULL DEFAULT '{}',
    model_id         TEXT,
    template_version TEXT,
    overlay_ids_json TEXT NOT NULL DEFAULT '[]',
    created_at       TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_incidents_agg ON incidents(workspace_id, workflow_id, category, code, created_at);
CREATE INDEX IF NOT EXISTS idx_incidents_flow ON incidents(flow_id, created_at);

CREATE TABLE IF NOT EXISTS eval_cases (
    case_id             TEXT PRIMARY KEY,
    source_incident_id  TEXT,
    source_artifact_key TEXT,
    workflow_id         TEXT NOT NULL,
    node_id             TEXT NOT NULL,
    title               TEXT NOT NULL,
    input_blob_hash     TEXT NOT NULL,
    expected_blob_hash  TEXT,
    assertions_json     TEXT NOT NULL DEFAULT '{}',
    active              INTEGER NOT NULL DEFAULT 1,
    created_at          TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_eval_cases_wf ON eval_cases(workflow_id, active);

CREATE TABLE IF NOT EXISTS evolution_overlays (
    overlay_id           TEXT PRIMARY KEY,
    proposal_id          TEXT NOT NULL,
    target_kind          TEXT NOT NULL,
    target_ref           TEXT NOT NULL,
    version              INTEGER NOT NULL,
    content_blob_hash    TEXT NOT NULL,
    prev_blob_hash       TEXT,
    status               TEXT NOT NULL,
    injected_count       INTEGER NOT NULL DEFAULT 0,
    target_metric_before TEXT,
    target_metric_after  TEXT,
    activated_at         TEXT,
    updated_at           TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_evolution_overlays_status ON evolution_overlays(status, target_kind);

CREATE TABLE IF NOT EXISTS rsi_proposals (
    proposal_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    dimension TEXT NOT NULL,
    patch_target TEXT NOT NULL,
    target_ref TEXT NOT NULL,
    root_cause TEXT NOT NULL,
    title TEXT NOT NULL,
    diagnosis TEXT NOT NULL,
    proposed_patch TEXT NOT NULL,
    expected_gain TEXT NOT NULL,
    regression_risk TEXT NOT NULL DEFAULT '',
    evidence_citations_json TEXT NOT NULL DEFAULT '[]',
    critic_verdict TEXT NOT NULL DEFAULT 'pending',
    critic_notes TEXT,
    eval_status TEXT NOT NULL DEFAULT 'pending',
    status TEXT NOT NULL DEFAULT 'proposed',
    parent_proposal_id TEXT,
    rollback_snapshot TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_rsi_proposals_flow ON rsi_proposals(flow_id, created_at);
CREATE INDEX IF NOT EXISTS idx_rsi_proposals_status ON rsi_proposals(status, updated_at);

CREATE TABLE IF NOT EXISTS session_runtime_bindings (
    flow_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    active_runtime_id TEXT,
    active_model_id TEXT,
    context_epoch INTEGER NOT NULL DEFAULT 1,
    handles_json TEXT NOT NULL DEFAULT '{}',
    pending_handoff_json TEXT,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(flow_id, scope_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

-- ============================================================
-- v8.0 Bot 可组合助手底座、全双工 IM 通道、协作群聊与行动项表
-- ============================================================

CREATE TABLE IF NOT EXISTS bots (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    avatar TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    tags_json TEXT NOT NULL DEFAULT '[]',
    runtime_id TEXT,
    model TEXT,
    config_path TEXT NOT NULL,
    config_hash TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS channel_accounts (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    display_name TEXT NOT NULL,
    region TEXT NOT NULL DEFAULT 'feishu',
    transport TEXT NOT NULL DEFAULT 'websocket',
    app_id TEXT NOT NULL DEFAULT '',
    secret_ref TEXT NOT NULL DEFAULT '',
    bot_external_id TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'disconnected',
    last_error TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS bot_channel_bindings (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    dm_policy TEXT NOT NULL DEFAULT 'pairing',
    group_policy TEXT NOT NULL DEFAULT 'allowlist',
    require_mention INTEGER NOT NULL DEFAULT 1,
    ignore_mention_all INTEGER NOT NULL DEFAULT 1,
    allowed_chats_json TEXT NOT NULL DEFAULT '[]',
    allowed_users_json TEXT NOT NULL DEFAULT '[]',
    is_primary INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY(bot_id) REFERENCES bots(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_bot_channel_bindings_bot ON bot_channel_bindings(bot_id);
CREATE INDEX IF NOT EXISTS idx_bot_channel_bindings_account ON bot_channel_bindings(account_id);

CREATE TABLE IF NOT EXISTS bot_workflow_bindings (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL,
    workflow_id TEXT NOT NULL,
    workspace_id TEXT,
    mode TEXT NOT NULL DEFAULT 'trigger',
    description TEXT NOT NULL DEFAULT '',
    events_json TEXT NOT NULL DEFAULT '[]',
    schedule_cron TEXT,
    notify_target TEXT,
    auto_create_room INTEGER NOT NULL DEFAULT 0,
    enabled INTEGER NOT NULL DEFAULT 1,
    FOREIGN KEY(bot_id) REFERENCES bots(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_bot_workflow_bindings_bot ON bot_workflow_bindings(bot_id);

CREATE TABLE IF NOT EXISTS collaboration_rooms (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    topic TEXT NOT NULL DEFAULT '',
    blackboard_json TEXT NOT NULL DEFAULT '{}',
    primary_bot_id TEXT,
    external_channel_kind TEXT,
    external_account_id TEXT,
    external_chat_id TEXT,
    max_bot_hops INTEGER NOT NULL DEFAULT 3,
    archived INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    avatar TEXT
);

CREATE TABLE IF NOT EXISTS room_members (
    room_id TEXT NOT NULL,
    member_kind TEXT NOT NULL,
    member_id TEXT NOT NULL,
    display_name TEXT,
    external_id TEXT,
    bound_account_id TEXT,
    joined_at TEXT NOT NULL,
    PRIMARY KEY(room_id, member_kind, member_id),
    FOREIGN KEY(room_id) REFERENCES collaboration_rooms(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS room_messages (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL,
    sender_kind TEXT NOT NULL,
    sender_id TEXT NOT NULL,
    external_message_id TEXT,
    reply_to_id TEXT,
    hop_depth INTEGER NOT NULL DEFAULT 0,
    content_json TEXT NOT NULL DEFAULT '{}',
    card_state_json TEXT,
    created_at TEXT NOT NULL,
    FOREIGN KEY(room_id) REFERENCES collaboration_rooms(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_room_messages_room ON room_messages(room_id, created_at);

CREATE TABLE IF NOT EXISTS action_items (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL DEFAULT 'p2',
    status TEXT NOT NULL DEFAULT 'open',
    owner_kind TEXT NOT NULL,
    owner_ref TEXT NOT NULL,
    creator_bot_id TEXT,
    source TEXT NOT NULL DEFAULT 'manual',
    linked_workspace_id TEXT,
    linked_flow_id TEXT,
    linked_room_id TEXT,
    linked_external_chat_id TEXT,
    due_at TEXT,
    next_followup_at TEXT,
    last_nudged_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_action_items_status ON action_items(status, priority, due_at);
CREATE INDEX IF NOT EXISTS idx_action_items_owner ON action_items(owner_kind, owner_ref);
CREATE INDEX IF NOT EXISTS idx_action_items_flow ON action_items(linked_flow_id);

CREATE TABLE IF NOT EXISTS bot_routines (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL,
    routine_key TEXT NOT NULL,
    cron_expr TEXT NOT NULL,
    timezone TEXT NOT NULL DEFAULT 'Asia/Shanghai',
    enabled INTEGER NOT NULL DEFAULT 1,
    last_run_at TEXT,
    next_run_at TEXT,
    last_status TEXT,
    FOREIGN KEY(bot_id) REFERENCES bots(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_bot_routines_bot ON bot_routines(bot_id);

CREATE TABLE IF NOT EXISTS bot_audit_logs (
    id TEXT PRIMARY KEY,
    bot_id TEXT NOT NULL,
    action TEXT NOT NULL,
    risk_level TEXT NOT NULL,
    decision TEXT NOT NULL,
    target_ref TEXT,
    payload_summary TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    FOREIGN KEY(bot_id) REFERENCES bots(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_bot_audit_logs_bot ON bot_audit_logs(bot_id, created_at DESC);

CREATE TABLE IF NOT EXISTS channel_pairings (
    code TEXT PRIMARY KEY,
    account_id TEXT NOT NULL,
    external_user_id TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY(account_id) REFERENCES channel_accounts(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS inbound_dedup (
    dedup_key TEXT PRIMARY KEY,
    channel_kind TEXT NOT NULL,
    external_chat_id TEXT NOT NULL,
    external_message_id TEXT NOT NULL,
    first_account_id TEXT NOT NULL,
    resolved_room_id TEXT,
    mentions_json TEXT NOT NULL DEFAULT '[]',
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_inbound_dedup_created ON inbound_dedup(created_at);

CREATE TABLE IF NOT EXISTS bot_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    bot_id TEXT NOT NULL,
    session_scope TEXT NOT NULL DEFAULT 'desktop:main',
    role TEXT NOT NULL,
    runtime_id TEXT,
    model_id TEXT,
    content TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    FOREIGN KEY(bot_id) REFERENCES bots(id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_bot_messages_scope ON bot_messages(bot_id, session_scope, id);

CREATE TABLE IF NOT EXISTS channel_contacts (
    account_id TEXT NOT NULL,
    external_user_id TEXT NOT NULL,
    external_chat_id TEXT NOT NULL,
    chat_kind TEXT NOT NULL DEFAULT 'direct',
    display_name TEXT NOT NULL DEFAULT '',
    last_seen_at TEXT NOT NULL,
    PRIMARY KEY(account_id, external_user_id, external_chat_id)
);

CREATE INDEX IF NOT EXISTS idx_channel_contacts_last_seen ON channel_contacts(account_id, last_seen_at DESC);

-- ============================================================
-- v9.0 插件隔离 KV 存储与声明式配置表
-- ============================================================

-- 注意：namespace 必须由调用方使用无碰撞编码（如长度前缀 BLAKE3 hex），严禁直接 format!("{origin}:{name}") 拼接；
-- plugin_kv_list_prefix 的 SUBSTR 精确前缀匹配面向小规模插件 KV（避免 LIKE 通配符与 ASCII 大小写不敏感问题）。
CREATE TABLE IF NOT EXISTS plugin_kv (
    namespace TEXT NOT NULL,
    key TEXT NOT NULL,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (namespace, key)
);

CREATE TABLE IF NOT EXISTS plugin_configs (
    plugin_origin TEXT NOT NULL,
    plugin_name TEXT NOT NULL,
    config_json TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (plugin_origin, plugin_name)
);

-- ============================================================
-- 全局应用级设置 KV 表（例如 worktree_global_settings）
-- ============================================================

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- ============================================================
-- 多运行时适配 v3：原生子代理追踪与会话级权限授权表
-- ============================================================

CREATE TABLE IF NOT EXISTS subagent_runs (
    subagent_id TEXT PRIMARY KEY,
    flow_id TEXT NOT NULL,
    parent_turn_id TEXT NOT NULL,
    parent_subagent_id TEXT,
    parent_call_id TEXT,
    runtime_id TEXT NOT NULL,
    model_id TEXT,
    reasoning_effort TEXT,
    title TEXT NOT NULL,
    description TEXT,
    role_label TEXT,
    status TEXT NOT NULL,
    current_action TEXT,
    summary TEXT,
    error TEXT,
    input_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    tool_calls_count INTEGER NOT NULL DEFAULT 0,
    started_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    finished_at TEXT,
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);
CREATE INDEX IF NOT EXISTS idx_subagent_runs_flow ON subagent_runs(flow_id, started_at);
CREATE INDEX IF NOT EXISTS idx_subagent_runs_turn ON subagent_runs(flow_id, parent_turn_id);

CREATE TABLE IF NOT EXISTS session_permission_grants (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    flow_id TEXT NOT NULL,
    grant_key TEXT NOT NULL,
    tool_name TEXT NOT NULL,
    scope TEXT NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(flow_id, grant_key),
    FOREIGN KEY(flow_id) REFERENCES flows(flow_id) ON DELETE CASCADE
);

-- 多运行时适配 v3 二期：按规范 modelId 持久化运行时选项偏好记忆
CREATE TABLE IF NOT EXISTS model_option_preferences (
    runtime_id TEXT NOT NULL,
    canonical_model_id TEXT NOT NULL,
    reasoning_effort TEXT,
    extra_options_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL,
    PRIMARY KEY (runtime_id, canonical_model_id)
);

-- 多运行时适配 v3 三期（Phase 3A）：运行时原生轮次/会话 Diff 只读快照表
CREATE TABLE IF NOT EXISTS turn_diffs (
    flow_id TEXT NOT NULL,
    scope_key TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    runtime_id TEXT NOT NULL,
    unified_diff TEXT,
    files_json TEXT NOT NULL,
    is_cumulative INTEGER NOT NULL DEFAULT 0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (flow_id, scope_key, turn_id)
);
CREATE INDEX IF NOT EXISTS idx_turn_diffs_flow_scope ON turn_diffs(flow_id, scope_key, updated_at);
"#;

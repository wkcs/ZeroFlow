use super::*;
use crate::render::{NOTES_END_MARKER, NOTES_START_MARKER};

#[test]
fn sqlite_wal_store_and_render_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("state.db")).unwrap();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-1".into(),
            name: "demo".into(),
            root_path: dir.path().display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: vec!["zeroflow-ui".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: BTreeMap::new(),
            worktree_config: WorkspaceWorktreeConfig::default(),
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
    store
        .insert_flow(&FlowRecord {
            flow_id: "20261205-001".into(),
            workspace_id: "ws-1".into(),
            workflow_id: "feature-delivery".into(),
            workflow_name: "标准特性研发交付流".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: "schema: zeroflow/v1".into(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: Some("claude:orch-1".into()),
            active_node_key: Some("clarify".into()),
            total_reworks: 0,
            total_human_turns: 1,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: "2026-12-05T14:00:00+08:00".into(),
            updated_at: "2026-12-05T14:05:00+08:00".into(),
        })
        .unwrap();
    store
        .upsert_node(&NodeRecord {
            flow_id: "20261205-001".into(),
            node_key: "clarify".into(),
            parent_node_key: None,
            node_id: "clarify".into(),
            title: "需求澄清".into(),
            dir_rel_path: "01-clarify".into(),
            kind: "task".into(),
            is_dynamic: false,
            mode: "task".into(),
            status: "completed".into(),
            depends_on: vec![],
            outputs: vec![],
            active_output: Some("next".into()),
            agent_id: Some("analyst".into()),
            runtime_id: Some("claude-code".into()),
            model_id: Some("claude-sonnet-4-6".into()),
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 1,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 1,
            started_at: Some("2026-12-05T14:00:00+08:00".into()),
            finished_at: Some("2026-12-05T14:05:00+08:00".into()),
        })
        .unwrap();
    store
        .append_orchestrator_note("20261205-001", "确认采用无状态 JWT")
        .unwrap();

    let (readme, resume) = store.render_flow_docs("20261205-001").unwrap();
    assert!(readme.contains("需求澄清"));
    assert!(readme.contains(NOTES_START_MARKER));
    assert!(readme.contains("确认采用无状态 JWT"));
    assert!(readme.contains(NOTES_END_MARKER));
    assert!(resume.contains("claude:orch-1"));
    assert!(resume.contains("`clarify`"));

    // 测试 transcript 与多空间/全局待办查询
    assert_eq!(store.list_workspaces().unwrap().len(), 1);
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: "20261205-001",
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("claude-code"),
            model_id: Some("claude-sonnet-4-6"),
            content: "请启动需求澄清",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    let items = store
        .list_transcript_items("20261205-001", Some("orchestrator"), None)
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].content, "请启动需求澄清");
}

#[test]
fn runtime_agent_shared_assets_crud_and_legacy_workspace_migration() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE workspaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL UNIQUE,
                default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                max_concurrency INTEGER NOT NULL DEFAULT 3,
                created_at TEXT NOT NULL
            );
            INSERT INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
            VALUES ('ws-old', 'OldWS', 'E:/old', 'codex', 2, '2026-01-01T00:00:00Z');",
        )
        .unwrap();
    }
    let store = Store::open(&db_path).unwrap();
    let ws = store.get_workspace("ws-old").unwrap().unwrap();
    assert_eq!(ws.default_runtime, "codex");
    assert_eq!(ws.mcps, vec!["zeroflow-ui"]);

    let now = Utc::now().to_rfc3339();
    store
        .upsert_runtime_config(&RuntimeConfigRecord {
            runtime_id: "codex".into(),
            display_name: "Codex".into(),
            adapter_id: "codex".into(),
            enabled: true,
            binary_path: Some("C:/codex.exe".into()),
            default_model: Some("gpt-6.2-sol".into()),
            default_reasoning_effort: Some("high".into()),
            env: BTreeMap::from([("A".into(), "1".into())]),
            extra_args: vec![],
            last_scanned_at: Some(now.clone()),
            cached_scan_json: None,
            updated_at: now.clone(),
        })
        .unwrap();
    assert_eq!(
        store.get_runtime_config("codex").unwrap().unwrap().default_model.as_deref(),
        Some("gpt-6.2-sol")
    );

    store
        .upsert_shared_skill(&SharedSkillRecord {
            id: "rust-pro".into(),
            name: "Rust Pro".into(),
            description: "Rust skill".into(),
            source: "custom".into(),
            plugin_id: None,
            source_path: None,
            content_md: "# Rust".into(),
            tags: vec!["rust".into()],
            enabled: true,
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();
    assert_eq!(store.list_shared_skills().unwrap().len(), 1);

    store
        .upsert_shared_mcp(&SharedMcpRecord {
            id: "github".into(),
            name: "GitHub".into(),
            description: "GH MCP".into(),
            transport: "stdio".into(),
            command: Some("npx".into()),
            args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            source: "custom".into(),
            plugin_id: None,
            enabled: true,
            tags: vec![],
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();
    assert_eq!(store.list_shared_mcps().unwrap().len(), 1);

    store
        .upsert_agent(&AgentProfileRecord {
            id: "dev-1".into(),
            name: "Dev".into(),
            description: "Coder".into(),
            role_kind: "executor".into(),
            source: "custom".into(),
            plugin_id: None,
            readonly: false,
            runtime_id: Some("codex".into()),
            model_id: Some("gpt-6.2-sol".into()),
            reasoning_effort: Some("high".into()),
            skills: vec!["rust-pro".into()],
            mcps: vec!["github".into()],
            hooks: vec![],
            cli_tools: vec!["cargo".into()],
            tools_policy: ToolsPolicy::default(),
            env: BTreeMap::new(),
            system_prompt: "Write Rust".into(),
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();
    assert_eq!(store.get_agent("dev-1").unwrap().unwrap().skills, vec!["rust-pro"]);
}

#[test]
fn reconcile_orphaned_running_state_marks_stale_sessions_and_preserves_completed_supervised_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("orphan.db")).unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-orphan".into(),
            name: "OrphanWS".into(),
            root_path: dir.path().display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: vec!["zeroflow-ui".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: BTreeMap::new(),
            worktree_config: WorkspaceWorktreeConfig::default(),
            created_at: now.clone(),
        })
        .unwrap();
    let flow_id = "flow-orphan-1";
    store
        .insert_flow(&FlowRecord {
            flow_id: flow_id.into(),
            workspace_id: "ws-orphan".into(),
            workflow_id: "feature-delivery".into(),
            workflow_name: "孤儿状态测试".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: "schema: zeroflow/v1".into(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: Some("n-orphan-run".into()),
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();

    let mk_node = |key: &str, status: &str| NodeRecord {
        flow_id: flow_id.into(),
        node_key: key.into(),
        parent_node_key: None,
        node_id: key.into(),
        title: key.into(),
        dir_rel_path: key.into(),
        kind: "task".into(),
        is_dynamic: false,
        mode: "task".into(),
        status: status.into(),
        depends_on: vec![],
        outputs: vec![],
        active_output: None,
        agent_id: None,
        runtime_id: None,
        model_id: None,
        resume_session_id: None,
        last_summary: None,
        task_inputs_json: None,
        attempts: 1,
        rework_count: 0,
        review_rework_count: 0,
        human_turns: 0,
        started_at: Some(now.clone()),
        finished_at: None,
    };
    let mk_sess = |run_id: &str, node_key: &str, status: &str| AgentSessionRecord {
        run_id: run_id.into(),
        flow_id: flow_id.into(),
        node_key: node_key.into(),
        role: "executor".into(),
        title: node_key.into(),
        agent_id: None,
        runtime_id: "claude-code".into(),
        model_id: None,
        dispatched_by_run_id: None,
        dispatched_by_node_key: Some("_orchestrator".into()),
        dispatched_by_session_id: None,
        vendor_session_id: None,
        status: status.into(),
        brief: String::new(),
        last_summary: None,
        parent_notified: false,
        attempt: 1,
        created_at: now.clone(),
        updated_at: now.clone(),
        finished_at: if status == "completed" { Some(now.clone()) } else { None },
    };

    store.upsert_node(&mk_node("n-orphan-run", "running")).unwrap();
    store.upsert_node(&mk_node("n-orphan-disp", "running")).unwrap();
    store.upsert_node(&mk_node("n-expanding", "expanding")).unwrap();
    store.upsert_node(&mk_node("n-verifying", "verifying")).unwrap();
    store.upsert_node(&mk_node("n-supervised-done", "running")).unwrap();

    store
        .upsert_agent_session(&mk_sess("run-1", "n-orphan-run", "running"))
        .unwrap();
    store
        .upsert_agent_session(&mk_sess("run-2", "n-orphan-disp", "dispatched"))
        .unwrap();
    store
        .upsert_agent_session(&mk_sess("run-3", "n-supervised-done", "completed"))
        .unwrap();

    let (reconciled_sessions, reconciled_nodes) =
        store.reconcile_orphaned_running_state().unwrap();
    assert_eq!(reconciled_sessions, 2);
    assert_eq!(reconciled_nodes, 4);

    // 孤儿运行态会话与节点必须归位为 interrupted
    assert_eq!(store.get_agent_session("run-1").unwrap().status, "interrupted");
    assert!(store.get_agent_session("run-1").unwrap().finished_at.is_some());
    assert_eq!(store.get_agent_session("run-2").unwrap().status, "interrupted");
    assert_eq!(store.get_node(flow_id, "n-orphan-run").unwrap().status, "interrupted");
    assert_eq!(store.get_node(flow_id, "n-orphan-disp").unwrap().status, "interrupted");
    assert_eq!(store.get_node(flow_id, "n-expanding").unwrap().status, "interrupted");
    assert_eq!(store.get_node(flow_id, "n-verifying").unwrap().status, "interrupted");

    // 正常结束回合等待父编排 complete_node 的受监督节点保持 running 不被误杀
    assert_eq!(store.get_agent_session("run-3").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "n-supervised-done").unwrap().status, "running");
    // 存在孤儿运行态会话的工作流本身必须归位为 paused，避免重启后一直显示运行中
    assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");
}

#[test]
fn node_metrics_and_notification_channels_crud() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("metrics.db")).unwrap();
    let now = Utc::now().to_rfc3339();

    let id = store
        .record_node_metric(&NodeMetricRecord {
            id: 0,
            flow_id: "flow-m1".into(),
            node_key: "design".into(),
            attempt: 1,
            runtime_id: "claude-code".into(),
            model_id: Some("claude-sonnet-4".into()),
            status: "completed".into(),
            duration_ms: 18500,
            input_tokens: 4200,
            output_tokens: 1600,
            tokens_estimated: true,
            estimated_cost_usd: 0.0366,
            retry_count: 1,
            fallback_used: true,
            created_at: now.clone(),
        })
        .unwrap();
    assert!(id > 0);
    let list = store.list_node_metrics(Some("flow-m1"), 20).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].retry_count, 1);
    assert!(list[0].fallback_used);
    assert!(list[0].tokens_estimated);

    store
        .upsert_notification_channel(&NotificationChannelRecord {
            id: "ch-feishu-1".into(),
            name: "值守飞书".into(),
            kind: NotificationChannelKind::ImChannel,
            channel_account_id: "feishu-main".into(),
            target_id: "oc_duty_group".into(),
            target_label: Some("值守告警群".into()),
            webhook_url: String::new(),
            secret: None,
            enabled: true,
            events: vec!["approval".into(), "failed".into()],
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();
    let chs = store.list_notification_channels().unwrap();
    assert_eq!(chs.len(), 1);
    assert_eq!(chs[0].kind, NotificationChannelKind::ImChannel);
    assert_eq!(chs[0].channel_account_id, "feishu-main");
    assert_eq!(chs[0].target_id, "oc_duty_group");
    assert_eq!(chs[0].target_label.as_deref(), Some("值守告警群"));
    store.delete_notification_channel("ch-feishu-1").unwrap();
    assert!(store.list_notification_channels().unwrap().is_empty());
}

#[test]
fn delete_workspace_cascades_flows_and_cleans_non_fk_tables() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("workspace-delete.db")).unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-del".into(),
            name: "待删除项目".into(),
            root_path: "/tmp/ws-del".into(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 1,
            skills: Vec::new(),
            mcps: Vec::new(),
            hooks: Vec::new(),
            cli_tools: Vec::new(),
            env: Default::default(),
            worktree_config: WorkspaceWorktreeConfig::default(),
            created_at: now.clone(),
        })
        .unwrap();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-del".into(),
            workspace_id: "ws-del".into(),
            workflow_id: "wf".into(),
            workflow_name: "WF".into(),
            workflow_version: "1.0.0".into(),
            status: "completed".into(),
            workflow_yaml: String::new(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();
    store
        .record_node_metric(&NodeMetricRecord {
            id: 0,
            flow_id: "flow-del".into(),
            node_key: "design".into(),
            attempt: 1,
            runtime_id: "claude-code".into(),
            model_id: None,
            status: "completed".into(),
            duration_ms: 10,
            input_tokens: 1,
            output_tokens: 1,
            tokens_estimated: false,
            estimated_cost_usd: 0.0,
            retry_count: 0,
            fallback_used: false,
            created_at: now.clone(),
        })
        .unwrap();
    store
        .upsert_rsi_proposal(&RsiProposalRecord {
            proposal_id: "rsi-del".into(),
            flow_id: "flow-del".into(),
            workspace_id: "ws-del".into(),
            dimension: "skill_adherence".into(),
            patch_target: "skill".into(),
            target_ref: "zf-core".into(),
            root_cause: "test".into(),
            title: "测试提案".into(),
            diagnosis: "d".into(),
            proposed_patch: "p".into(),
            expected_gain: "g".into(),
            regression_risk: String::new(),
            evidence_citations: Vec::new(),
            critic_verdict: "pending".into(),
            critic_notes: None,
            eval_status: "pending".into(),
            status: "proposed".into(),
            parent_proposal_id: None,
            rollback_snapshot: None,
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();

    store.delete_workspace("ws-del").unwrap();
    assert!(store.get_workspace("ws-del").unwrap().is_none());
    assert!(store.list_flows_by_workspace("ws-del").unwrap().is_empty());
    assert!(store.list_node_metrics(Some("flow-del"), 20).unwrap().is_empty());
    assert!(store.list_rsi_proposals(Some("flow-del"), None, None, 20).unwrap().is_empty());
    assert!(matches!(
        store.delete_workspace("ws-del"),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn list_all_approvals_returns_pending_resolved_and_cancelled_records() {
    let store = Store::open_in_memory().unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-apr-all".into(),
            name: "WS".into(),
            root_path: "/tmp".into(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 1,
            skills: Vec::new(),
            mcps: Vec::new(),
            hooks: Vec::new(),
            cli_tools: Vec::new(),
            env: Default::default(),
            worktree_config: WorkspaceWorktreeConfig::default(),
            created_at: now.clone(),
        })
        .unwrap();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-apr-all".into(),
            workspace_id: "ws-apr-all".into(),
            workflow_id: "wf".into(),
            workflow_name: "WF".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: String::new(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();

    let mk = |id: &str, status: ApprovalStatus, resolved_at: Option<&str>| ApprovalRecord {
        approval_id: id.into(),
        flow_id: "flow-apr-all".into(),
        node_key: "_orchestrator".into(),
        kind: ApprovalKind::Question,
        status,
        payload: ApprovalPayload::Question {
            questions: vec![],
            title: id.into(),
            prompt: id.into(),
            fields: vec![],
        },
        verdict: None,
        resume_session_id: None,
        created_at: now.clone(),
        resolved_at: resolved_at.map(ToString::to_string),
    };
    store
        .upsert_approval(&mk("apr-pending", ApprovalStatus::Pending, None))
        .unwrap();
    store
        .upsert_approval(&mk("apr-resolved", ApprovalStatus::Resolved, Some(&now)))
        .unwrap();
    store
        .upsert_approval(&mk("apr-cancelled", ApprovalStatus::Cancelled, Some(&now)))
        .unwrap();

    let pending_only = store.list_all_pending_approvals().unwrap();
    assert_eq!(pending_only.len(), 1);
    assert_eq!(pending_only[0].approval_id, "apr-pending");

    let all = store.list_all_approvals().unwrap();
    assert_eq!(all.len(), 3, "全量查询必须同时包含待处理、已处理与已取消记录");
    assert_eq!(all[0].approval_id, "apr-pending", "待处理项应优先排在前面");
    assert!(all.iter().any(|a| a.approval_id == "apr-resolved"));
    assert!(all.iter().any(|a| a.approval_id == "apr-cancelled"));
}

#[test]
fn legacy_flows_table_migrates_and_roundtrips_session_title() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("legacy.db");
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE flows (\n                    flow_id TEXT PRIMARY KEY,\n                    workspace_id TEXT NOT NULL,\n                    workflow_id TEXT NOT NULL,\n                    workflow_name TEXT NOT NULL,\n                    workflow_version TEXT NOT NULL,\n                    status TEXT NOT NULL,\n                    workflow_yaml TEXT NOT NULL,\n                    inputs_json TEXT NOT NULL,\n                    orchestrator_session_id TEXT,\n                    active_node_key TEXT,\n                    total_reworks INTEGER NOT NULL DEFAULT 0,\n                    total_human_turns INTEGER NOT NULL DEFAULT 0,\n                    created_at TEXT NOT NULL,\n                    updated_at TEXT NOT NULL\n                );",
        )
        .unwrap();
    }
    let store = Store::open(&db).unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-legacy".into(),
            workspace_id: "ws-1".into(),
            workflow_id: "wf".into(),
            workflow_name: "测试工作流".into(),
            workflow_version: "1.0.0".into(),
            status: "pending".into(),
            workflow_yaml: String::new(),
            inputs_json: r#"{"requirement":"验证旧库迁移"}"#.into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();
    assert_eq!(store.get_flow("flow-legacy").unwrap().session_title, None);

    store
        .update_flow_session_title("flow-legacy", Some("  验证旧库迁移会话  "))
        .unwrap();
    assert_eq!(
        store.get_flow("flow-legacy").unwrap().session_title.as_deref(),
        Some("验证旧库迁移会话")
    );

    store
        .update_flow_session_title("flow-legacy", Some("   "))
        .unwrap();
    assert_eq!(store.get_flow("flow-legacy").unwrap().session_title, None);
}

#[test]
fn session_runtime_binding_roundtrip_stage_reset_and_legacy_migration() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_binding.db");

    // 模拟老版本数据库（缺少 session_runtime_bindings 表）
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE workspaces (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE,
                default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                max_concurrency INTEGER NOT NULL DEFAULT 3, created_at TEXT NOT NULL
            );
            CREATE TABLE flows (
                flow_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, workflow_id TEXT NOT NULL,
                workflow_name TEXT NOT NULL, workflow_version TEXT NOT NULL, status TEXT NOT NULL,
                workflow_yaml TEXT NOT NULL, inputs_json TEXT NOT NULL, orchestrator_session_id TEXT,
                active_node_key TEXT, total_reworks INTEGER NOT NULL DEFAULT 0,
                total_human_turns INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );",
        )
        .unwrap();
    }

    let store = Store::open(&db_path).unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-1".into(),
            name: "demo".into(),
            root_path: dir.path().display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: vec![],
            mcps: vec![],
            hooks: vec![],
            cli_tools: vec![],
            env: BTreeMap::new(),
            worktree_config: WorkspaceWorktreeConfig::default(),
            created_at: now.clone(),
        })
        .unwrap();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-b1".into(),
            workspace_id: "ws-1".into(),
            workflow_id: "wf".into(),
            workflow_name: "wf".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: "schema: zeroflow/v1".into(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();

    let mut handles = BTreeMap::new();
    handles.insert(
        "claude-code".into(),
        RuntimeHandleEntry {
            vendor_session_id: "claude-s1".into(),
            synced_transcript_id: 12,
            model_id: Some("claude-sonnet-4-5".into()),
            bound_at: now.clone(),
            last_input_tokens: Some(12_000),
            account_fingerprint: Some("acc-1".into()),
            agent_id: None,
            context_usage: None,
            auto_compaction_enabled: None,
            queue_steering_mode: None,
            queue_followup_mode: None,
            staged_rewind: None,
        },
    );
    let rec = SessionRuntimeBindingRecord {
        flow_id: "flow-b1".into(),
        scope_key: "_orchestrator".into(),
        active_runtime_id: Some("claude-code".into()),
        active_model_id: Some("claude-sonnet-4-5".into()),
        context_epoch: 1,
        handles,
        pending_handoff: None,
        updated_at: now.clone(),
    };
    store.upsert_session_runtime_binding(&rec).unwrap();

    let loaded = store
        .get_session_runtime_binding("flow-b1", "_orchestrator")
        .unwrap()
        .expect("应读取到刚写入的绑定记录");
    assert_eq!(loaded.handles["claude-code"].vendor_session_id, "claude-s1");
    assert_eq!(loaded.handles["claude-code"].synced_transcript_id, 12);

    // 登记切换意图时保留旧运行时句柄（支持切回无损复用）
    let staged = store
        .stage_session_runtime_switch(
            "flow-b1",
            "_orchestrator",
            "claude-code",
            Some("claude-sonnet-4-5"),
            "codex",
            Some("gpt-5.3-codex"),
            HandoffReason::ManualSwitch,
            false,
        )
        .unwrap();
    assert!(staged.handles.contains_key("claude-code"));
    assert_eq!(
        staged.pending_handoff.as_ref().unwrap().to_runtime,
        "codex"
    );
    assert_eq!(
        staged.pending_handoff.as_ref().unwrap().reason.as_str(),
        "manual_switch"
    );

    // 连续切换 A -> B -> C 时应沿用原始 from_runtime / from_model
    let chained = store
        .stage_session_runtime_switch(
            "flow-b1",
            "_orchestrator",
            "codex",
            Some("gpt-5.3-codex"),
            "gemini-cli",
            Some("gemini-2.5-pro"),
            HandoffReason::FallbackRetry,
            false,
        )
        .unwrap();
    let pending = chained.pending_handoff.as_ref().unwrap();
    assert_eq!(pending.from_runtime, "claude-code");
    assert_eq!(pending.from_model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(pending.to_runtime, "gemini-cli");
    assert_eq!(pending.to_model.as_deref(), Some("gemini-2.5-pro"));
    assert!(!pending.divider_written);

    // 硬边界重置：自增 epoch 并清空全部 handles 与 pending_handoff
    let reset = store
        .reset_session_runtime_epoch("flow-b1", "_orchestrator")
        .unwrap();
    assert_eq!(reset.context_epoch, 2);
    assert!(reset.handles.is_empty());
    assert!(reset.pending_handoff.is_none());

    // 删除后查询应返回 None
    store
        .delete_session_runtime_binding("flow-b1", "_orchestrator")
        .unwrap();
    assert!(store
        .get_session_runtime_binding("flow-b1", "_orchestrator")
        .unwrap()
        .is_none());
}

#[test]
fn plugin_kv_isolates_namespaces_and_matches_exact_prefix_with_wildcards() {
    let store = Store::open_in_memory().unwrap();

    // 不同命名空间同名键互不干扰
    assert_eq!(store.plugin_kv_get("ns-a", "k1").unwrap(), None);
    store.plugin_kv_set("ns-a", "k1", r#"{"v":1}"#).unwrap();
    store.plugin_kv_set("ns-b", "k1", r#"{"v":2}"#).unwrap();
    assert_eq!(
        store.plugin_kv_get("ns-a", "k1").unwrap().as_deref(),
        Some(r#"{"v":1}"#)
    );
    assert_eq!(
        store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
        Some(r#"{"v":2}"#)
    );

    // 覆盖更新
    store.plugin_kv_set("ns-a", "k1", r#"{"v":10}"#).unwrap();
    assert_eq!(
        store.plugin_kv_get("ns-a", "k1").unwrap().as_deref(),
        Some(r#"{"v":10}"#)
    );

    // 带 SQL LIKE 通配符 %、_、\ 与中文前缀的精确匹配及排序
    store.plugin_kv_set("ns-p", "a%b/2", r#""p2""#).unwrap();
    store.plugin_kv_set("ns-p", "a%b/1", r#""p1""#).unwrap();
    store.plugin_kv_set("ns-p", "aXXb/1", r#""wrong_pct""#).unwrap();
    store.plugin_kv_set("ns-p", "c_d/1", r#""u1""#).unwrap();
    store.plugin_kv_set("ns-p", "cXd/1", r#""wrong_under""#).unwrap();
    store.plugin_kv_set("ns-p", "e\\f/1", r#""slash""#).unwrap();
    store.plugin_kv_set("ns-p", "前缀:项1", r#""zh1""#).unwrap();
    store.plugin_kv_set("ns-p", "前缀X项2", r#""zh_other""#).unwrap();
    store.plugin_kv_set("ns-p", "Case/1", r#""upper""#).unwrap();
    store.plugin_kv_set("ns-p", "case/1", r#""lower""#).unwrap();

    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "a%b/").unwrap(),
        vec![
            ("a%b/1".to_string(), r#""p1""#.to_string()),
            ("a%b/2".to_string(), r#""p2""#.to_string()),
        ]
    );
    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "c_d/").unwrap(),
        vec![("c_d/1".to_string(), r#""u1""#.to_string())]
    );
    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "e\\f/").unwrap(),
        vec![("e\\f/1".to_string(), r#""slash""#.to_string())]
    );
    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "前缀:").unwrap(),
        vec![("前缀:项1".to_string(), r#""zh1""#.to_string())]
    );
    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "case/").unwrap(),
        vec![("case/1".to_string(), r#""lower""#.to_string())]
    );
    assert_eq!(store.plugin_kv_list_prefix("ns-p", "").unwrap().len(), 10);

    // 同名同前缀跨命名空间查询隔离
    store.plugin_kv_set("ns-b", "a%b/1", r#""other_ns""#).unwrap();
    assert_eq!(
        store.plugin_kv_list_prefix("ns-p", "a%b/").unwrap(),
        vec![
            ("a%b/1".to_string(), r#""p1""#.to_string()),
            ("a%b/2".to_string(), r#""p2""#.to_string()),
        ]
    );
    assert_eq!(
        store.plugin_kv_list_prefix("ns-b", "a%b/").unwrap(),
        vec![("a%b/1".to_string(), r#""other_ns""#.to_string())]
    );

    // 单键删除返回值区分存在与否
    assert!(store.plugin_kv_delete("ns-a", "k1").unwrap());
    assert!(!store.plugin_kv_delete("ns-a", "k1").unwrap());
    assert_eq!(store.plugin_kv_get("ns-a", "k1").unwrap(), None);
    assert_eq!(
        store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
        Some(r#"{"v":2}"#)
    );

    // 删除命名空间清理不影响其他命名空间
    assert_eq!(store.plugin_kv_delete_namespace("ns-p").unwrap(), 10);
    assert_eq!(store.plugin_kv_delete_namespace("ns-p").unwrap(), 0);
    assert_eq!(store.plugin_kv_list_prefix("ns-p", "").unwrap(), vec![]);
    assert_eq!(
        store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
        Some(r#"{"v":2}"#)
    );
}

#[test]
fn plugin_configs_roundtrip_update_and_delete() {
    let store = Store::open_in_memory().unwrap();

    assert_eq!(store.plugin_config_get("npm", "jira").unwrap(), None);
    store
        .plugin_config_set("npm", "jira", r#"{"baseUrl":"https://a.example"}"#)
        .unwrap();
    store
        .plugin_config_set("github", "jira", r#"{"baseUrl":"https://b.example"}"#)
        .unwrap();

    assert_eq!(
        store.plugin_config_get("npm", "jira").unwrap().as_deref(),
        Some(r#"{"baseUrl":"https://a.example"}"#)
    );
    assert_eq!(
        store.plugin_config_get("github", "jira").unwrap().as_deref(),
        Some(r#"{"baseUrl":"https://b.example"}"#)
    );

    // 覆盖更新
    store
        .plugin_config_set("npm", "jira", r#"{"baseUrl":"https://a2.example"}"#)
        .unwrap();
    assert_eq!(
        store.plugin_config_get("npm", "jira").unwrap().as_deref(),
        Some(r#"{"baseUrl":"https://a2.example"}"#)
    );

    // 删除返回 bool 且仅删除目标来源插件
    assert!(store.plugin_config_delete("npm", "jira").unwrap());
    assert!(!store.plugin_config_delete("npm", "jira").unwrap());
    assert_eq!(store.plugin_config_get("npm", "jira").unwrap(), None);
    assert_eq!(
        store.plugin_config_get("github", "jira").unwrap().as_deref(),
        Some(r#"{"baseUrl":"https://b.example"}"#)
    );
}

#[test]
fn plugin_kv_set_with_limit_enforces_limit_atomically_and_allows_overwrite() {
    use std::sync::Barrier;
    use std::thread;

    let store = Arc::new(Store::open_in_memory().unwrap());
    let max_keys = 16usize;
    let thread_count = 12usize;
    let barrier = Arc::new(Barrier::new(thread_count));

    // 12 个线程并发各写入 8 个不同新键（共 96 个），原子上限必须保证严格 <= 16
    let handles: Vec<_> = (0..thread_count)
        .map(|t| {
            let s = store.clone();
            let b = barrier.clone();
            thread::spawn(move || {
                b.wait();
                let mut ok_count = 0usize;
                for i in 0..8 {
                    if s.plugin_kv_set_with_limit(
                        "ns-limit",
                        &format!("t{t}-k{i}"),
                        r#"{"v":1}"#,
                        max_keys,
                    )
                    .unwrap()
                    {
                        ok_count += 1;
                    }
                }
                ok_count
            })
        })
        .collect();
    let total_ok: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(total_ok, max_keys);
    let stored = store.plugin_kv_list_prefix("ns-limit", "").unwrap();
    assert_eq!(stored.len(), max_keys);

    // 已满时覆盖既有键必须允许，插入新键必须返回 false
    let existing_key = stored[0].0.clone();
    assert!(store
        .plugin_kv_set_with_limit("ns-limit", &existing_key, r#"{"v":2}"#, max_keys)
        .unwrap());
    assert_eq!(
        store.plugin_kv_get("ns-limit", &existing_key).unwrap().as_deref(),
        Some(r#"{"v":2}"#)
    );
    assert!(!store
        .plugin_kv_set_with_limit("ns-limit", "overflow", r#"{"v":3}"#, max_keys)
        .unwrap());
    assert_eq!(store.plugin_kv_get("ns-limit", "overflow").unwrap(), None);

    // 删除 1 个键后即可再次新增
    assert!(store.plugin_kv_delete("ns-limit", &existing_key).unwrap());
    assert!(store
        .plugin_kv_set_with_limit("ns-limit", "refilled", r#"{"v":4}"#, max_keys)
        .unwrap());
    assert_eq!(store.plugin_kv_list_prefix("ns-limit", "").unwrap().len(), max_keys);
}

#[test]
fn plugin_kv_set_with_limit_uses_immediate_tx_avoiding_cross_connection_busy() {
    use std::thread;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("plugin_kv_immediate.db");
    let store1 = Store::open(&db_path).unwrap();
    let store2 = Store::open(&db_path).unwrap();
    // 配置 busy_timeout：IMMEDIATE 事务在 BEGIN IMMEDIATE 阶段等待写锁释放，不会触发读升写 SQLITE_BUSY
    store2
        .conn
        .lock()
        .unwrap()
        .busy_timeout(Duration::from_secs(5))
        .unwrap();

    // 场景 A：连接 1 持写锁插入第 1 条记录且未提交（max_keys = 2），连接 2 并发写入第 2 条记录
    {
        let mut conn1 = store1.conn.lock().unwrap();
        let tx1 = conn1
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx1.execute(
            "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["ns-cross", "k1", r#"{"v":1}"#, "2026-01-01T00:00:00Z"],
        )
        .unwrap();

        let s2 = store2.clone();
        let handle = thread::spawn(move || {
            s2.plugin_kv_set_with_limit("ns-cross", "k2", r#"{"v":2}"#, 2)
        });

        // 留出窗口让连接 2 进入事务：若为 DEFERRED 会先读后写立即 SQLITE_BUSY；若为 IMMEDIATE 则等待提交
        thread::sleep(Duration::from_millis(80));
        tx1.commit().unwrap();
        drop(conn1);

        let inserted = handle
            .join()
            .expect("并发线程不应 panic")
            .expect("IMMEDIATE 事务等待写锁后应成功提交，绝不触发 SQLITE_BUSY");
        assert!(inserted);
    }
    assert_eq!(store1.plugin_kv_list_prefix("ns-cross", "").unwrap().len(), 2);

    // 场景 B：连接 1 持写锁写满上限（max_keys = 1），连接 2 等待后看到最新计数并干净返回 Ok(false)
    {
        let mut conn1 = store1.conn.lock().unwrap();
        let tx1 = conn1
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx1.execute(
            "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params!["ns-cap", "k1", r#"{"v":1}"#, "2026-01-01T00:00:00Z"],
        )
        .unwrap();

        let s2 = store2.clone();
        let handle = thread::spawn(move || {
            s2.plugin_kv_set_with_limit("ns-cap", "k2", r#"{"v":2}"#, 1)
        });

        thread::sleep(Duration::from_millis(80));
        tx1.commit().unwrap();
        drop(conn1);

        let inserted = handle
            .join()
            .expect("并发线程不应 panic")
            .expect("IMMEDIATE 事务等待后应干净判断上限，绝不触发 SQLITE_BUSY");
        assert!(!inserted, "已达 max_keys 上限时应返回 Ok(false)");
    }
    assert_eq!(store1.plugin_kv_list_prefix("ns-cap", "").unwrap().len(), 1);
}

#[test]
fn worktree_legacy_migration_and_crud_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("legacy_worktree.db");

    // 模拟旧版本数据库：缺少 workspaces.worktree_config_json、flows.worktree_* 四列以及 app_settings 表
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE workspaces (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                root_path TEXT NOT NULL UNIQUE,
                default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                max_concurrency INTEGER NOT NULL DEFAULT 3,
                created_at TEXT NOT NULL
            );
            INSERT INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
            VALUES ('ws-legacy', 'LegacyProj', '/tmp/legacy-proj', 'claude-code', 2, '2026-01-01T00:00:00Z');
            CREATE TABLE flows (
                flow_id TEXT PRIMARY KEY,
                workspace_id TEXT NOT NULL,
                workflow_id TEXT NOT NULL,
                workflow_name TEXT NOT NULL,
                workflow_version TEXT NOT NULL,
                status TEXT NOT NULL,
                workflow_yaml TEXT NOT NULL,
                inputs_json TEXT NOT NULL,
                orchestrator_session_id TEXT,
                active_node_key TEXT,
                total_reworks INTEGER NOT NULL DEFAULT 0,
                total_human_turns INTEGER NOT NULL DEFAULT 0,
                created_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
            VALUES ('flow-old', 'ws-legacy', 'wf', 'WF', '1.0.0', 'completed', '', '{}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
        )
        .unwrap();
    }

    // 幂等迁移打开（连续打开两次确认幂等）
    let _first_open = Store::open(&db_path).unwrap();
    let store = Store::open(&db_path).unwrap();

    // 验证旧工作空间获得默认 Worktree 配置
    let ws = store.get_workspace("ws-legacy").unwrap().unwrap();
    assert_eq!(ws.worktree_config.branch_template, "zf/{slug}");
    assert_eq!(ws.worktree_config.setup_timeout_secs, 300);
    assert!(ws.worktree_config.shared_directories.is_empty());

    // 更新项目级 Worktree 配置
    let custom_cfg = WorkspaceWorktreeConfig {
        default_base_branch: Some("develop".into()),
        branch_template: "feat/{issue}-{slug}".into(),
        shared_directories: vec!["node_modules".into(), ".cache".into()],
        copy_paths: vec![".env.local".into()],
        setup_command: Some("pnpm install".into()),
        setup_timeout_secs: 600,
    };
    store
        .update_workspace_worktree_config("ws-legacy", &custom_cfg)
        .unwrap();
    let ws_updated = store.get_workspace("ws-legacy").unwrap().unwrap();
    assert_eq!(ws_updated.worktree_config, custom_cfg);
    assert!(matches!(
        store.update_workspace_worktree_config("ws-nonexistent", &custom_cfg),
        Err(StoreError::NotFound(_))
    ));

    // 验证旧会话的 4 个 worktree 字段平滑为 None
    let old_flow = store.get_flow("flow-old").unwrap();
    assert_eq!(old_flow.worktree_path, None);
    assert_eq!(old_flow.worktree_branch, None);
    assert_eq!(old_flow.worktree_base, None);
    assert_eq!(old_flow.worktree_state, None);

    // 创建真实子目录测试 worktree 绑定更新与路径反查
    let wt_dir = dir.path().join("wt-auth");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let wt_str = wt_dir.display().to_string();

    store
        .update_flow_worktree(
            "flow-old",
            Some(&wt_str),
            Some("zf/auth"),
            Some("main"),
            Some("preparing"),
        )
        .unwrap();
    let bound = store.get_flow("flow-old").unwrap();
    assert_eq!(bound.worktree_path.as_deref(), Some(wt_str.as_str()));
    assert_eq!(bound.worktree_branch.as_deref(), Some("zf/auth"));
    assert_eq!(bound.worktree_base.as_deref(), Some("main"));
    assert_eq!(bound.worktree_state.as_deref(), Some("preparing"));

    // 再插入一条绑定同一 Worktree 的会话，验证按路径反查与末尾斜杠容错
    let now = Utc::now().to_rfc3339();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-new".into(),
            workspace_id: "ws-legacy".into(),
            workflow_id: "plain-chat".into(),
            workflow_name: "普通对话".into(),
            workflow_version: "1.0.0".into(),
            status: "running".into(),
            workflow_yaml: String::new(),
            inputs_json: "{}".into(),
            session_title: Some("认证改造".into()),
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: Some(wt_str.clone()),
            worktree_branch: Some("zf/auth".into()),
            worktree_base: Some("main".into()),
            worktree_state: Some("ready".into()),
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();

    let with_trailing = format!("{wt_str}/");
    let matched = store.list_flows_by_worktree_path(&with_trailing).unwrap();
    assert_eq!(matched.len(), 2);
    assert!(matched.iter().any(|f| f.flow_id == "flow-old"));
    assert!(matched.iter().any(|f| f.flow_id == "flow-new"));

    // 解除绑定后不再出现在按路径查询结果中
    store
        .update_flow_worktree("flow-old", None, None, None, None)
        .unwrap();
    let matched_after = store.list_flows_by_worktree_path(&wt_str).unwrap();
    assert_eq!(matched_after.len(), 1);
    assert_eq!(matched_after[0].flow_id, "flow-new");

    // 全局 app_settings 读写与覆盖
    assert_eq!(
        store.get_app_setting("worktree_global_settings").unwrap(),
        None
    );
    store
        .set_app_setting(
            "worktree_global_settings",
            r#"{"root_dir":"/custom/wt","show_external_worktrees":false}"#,
        )
        .unwrap();
    assert_eq!(
        store
            .get_app_setting("worktree_global_settings")
            .unwrap()
            .as_deref(),
        Some(r#"{"root_dir":"/custom/wt","show_external_worktrees":false}"#)
    );
    store
        .set_app_setting(
            "worktree_global_settings",
            r#"{"root_dir":null,"show_external_worktrees":true}"#,
        )
        .unwrap();
    assert_eq!(
        store
            .get_app_setting("worktree_global_settings")
            .unwrap()
            .as_deref(),
        Some(r#"{"root_dir":null,"show_external_worktrees":true}"#)
    );
}

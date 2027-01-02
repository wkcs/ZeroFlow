use std::collections::BTreeMap;
use std::path::PathBuf;

use zf_contracts::agent::{AgentHookConfig, AgentHookKind, ToolsPolicy};
use zf_contracts::model::ApprovalVerdict;
use zeroflow_desktop::commands::{
    AgentProfileInput, ChatAttachmentInput, MarketPublishParams, RuntimeConfigInput,
    SharedMcpInput, WorkspaceConfigInput,
};
use zeroflow_desktop::state::DesktopAppState;

#[path = "../../../../crates/zf-orchestrator/tests/stub_runtime.rs"]
mod stub_runtime;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("ZeroFlow repo root")
        .to_path_buf()
}

#[tokio::test]
async fn desktop_backend_full_workbench_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let clean_data = dir.path().join("clean_app_data");
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("my_project");
    std::fs::create_dir_all(&ws_dir).unwrap();

    // 0. 生产引导加载全部 9 个官方 CLI Runtime（已移除 cursor，新增 agy / qoder / codebuddy / pi / grok-build / dsh）
    let clean_state = DesktopAppState::boot(clean_data, repo_root()).await.unwrap();
    let clean_rts = clean_state.svc_probe_runtimes().await.unwrap();
    assert_eq!(clean_rts.len(), 9);
    for expected in [
        "claude-code",
        "codex",
        "opencode",
        "agy",
        "qoder",
        "codebuddy",
        "pi",
        "grok-build",
        "dsh",
    ] {
        assert!(clean_rts.iter().any(|r| r.id == expected));
    }
    assert!(!clean_rts.iter().any(|r| r.id == "cursor"));
    let clean_plugins = clean_state.svc_list_plugins();
    assert_eq!(
        clean_plugins
            .iter()
            .filter(|p| p.name.starts_with("zf.runtime."))
            .count(),
        9
    );
    clean_state.shutdown().await;

    let state = DesktopAppState::boot_with_extra_plugins(
        app_data,
        repo_root(),
        &[("zf.test.stub", &stub_runtime::PLUGIN)],
    )
    .await
    .unwrap();

    // 1. 内置市场已自动发布官方预置工作流 superpowers（且不含已下线的 feature-delivery / hotfix-triage）
    let catalog = state.svc_market_search("").unwrap();
    assert!(catalog.iter().any(|c| c.id == "superpowers"));
    assert!(!catalog.iter().any(|c| c.id == "feature-delivery"));
    assert!(!catalog.iter().any(|c| c.id == "hotfix-triage"));

    // 校验 Core 内置 3 个基础 Agents（orchestrator / studio-copilot / worker）与 5 个核心 Skills（zf-chat / zf-core / zf-orchestrator / zf-plugin-creator / zf-workflow-studio），
    // 且官方插件包持久化安装在 workflows/<id>/<version>/（含配套 agents/skills/templates）
    let seeded_agents = state.svc_list_agents().unwrap();
    let builtin_agent_ids: Vec<String> = seeded_agents
        .iter()
        .filter(|a| a.source == "builtin")
        .map(|a| a.id.clone())
        .collect();
    assert_eq!(builtin_agent_ids.len(), 3);
    assert!(builtin_agent_ids.iter().any(|id| id == "orchestrator"));
    assert!(builtin_agent_ids.iter().any(|id| id == "studio-copilot"));
    assert!(builtin_agent_ids.iter().any(|id| id == "worker"));

    let seeded_skills = state.svc_list_shared_skills().unwrap();
    let builtin_skill_ids: Vec<String> = seeded_skills
        .iter()
        .filter(|s| s.source == "builtin")
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(builtin_skill_ids.len(), 5);
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-chat"));
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-core"));
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-orchestrator"));
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-plugin-creator"));
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-workflow-studio"));

    // 官方工作流插件持久化安装目录保留完整领域资产与配套脚本（含 Unix 可执行位）
    let sp_installed = state.workflows_dir().join("superpowers").join("7.0.0");
    assert!(sp_installed.join("agents/tdd-implementer.md").is_file());
    assert!(sp_installed.join("skills/sp-brainstorming/SKILL.md").is_file());
    assert!(sp_installed.join("skills/sp-brainstorming/scripts/start-server.sh").is_file());
    assert!(sp_installed
        .join("skills/sp-debugging/find-polluter.sh")
        .is_file());
    assert!(sp_installed.join("templates/design-spec.md").is_file());
    let rs_installed = state.workflows_dir().join("research-synthesis").join("1.0.0");
    assert!(rs_installed.join("workflow.zf.yaml").is_file());
    assert!(rs_installed.join("agents/research-analyst.md").is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(sp_installed.join("skills/sp-brainstorming/scripts/start-server.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_ne!(mode & 0o111, 0, "start-server.sh 应保留可执行位");
        let dbg_mode = std::fs::metadata(
            sp_installed.join("skills/sp-debugging/find-polluter.sh"),
        )
        .unwrap()
        .permissions()
        .mode();
        assert_ne!(dbg_mode & 0o111, 0, "find-polluter.sh 应保留可执行位");
    }

    // 2. 探测运行时：包含 9 个官方运行时适配器与 1 个测试桩运行时
    let rts = state.svc_probe_runtimes().await.unwrap();
    assert_eq!(rts.len(), 10);

    // 校验统一配置目录下 skills / agents / mcp / hooks / desktop.db 均已落盘（且 agent.md 为标准 YAML Frontmatter）
    assert!(state.data_dir.join("desktop.db").is_file());
    assert!(state.skills_dir().join("zf-core/SKILL.md").is_file());
    assert!(state.skills_dir().join("zf-orchestrator/SKILL.md").is_file());
    let orch_md = std::fs::read_to_string(state.agents_dir().join("orchestrator.md")).unwrap();
    assert!(orch_md.contains("schema: zeroflow-agent/v1"));
    assert!(!orch_md.contains("\"schema\":"));
    assert!(state.mcp_dir().join("servers.json").is_file());
    assert!(state.hooks_dir().join("hooks.json").is_file());

    // 3. 绑定工作空间并从图形编排器 YAML 发布一个新工作流到市场
    let ws = state.svc_register_workspace("测试工程", &ws_dir.display().to_string()).unwrap();
    let custom_yaml = r#"
schema: zeroflow/v1
id: quick-check
name: 快速校验流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: clarify
    order: 1
    name: 需求确认
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
"#;
    assert!(state.svc_validate_workflow_yaml(custom_yaml).valid);
    let published = state
        .svc_market_publish_from_yaml(MarketPublishParams {
            id: "quick-check",
            name: "快速校验流",
            version: "1.0.0",
            description: "来自桌面端编排器发布",
            tags: vec!["custom".into()],
            workflow_yaml: custom_yaml,
            layout_json: Some(r#"{"schema":"zeroflow-layout/v1","nodes":{"clarify":{"x":120,"y":80}}}"#.into()),
        })
        .unwrap();
    assert_eq!(published.id, "quick-check");

    // 4. 从市场读取 YAML 与布局并在工作空间启动实例
    let loaded_layout = state
        .svc_market_get_layout("quick-check", Some("1.0.0"))
        .unwrap();
    assert!(loaded_layout.unwrap().contains("\"clarify\""));
    let loaded_yaml = state.svc_market_get_yaml("quick-check", Some("1.0.0")).unwrap();
    let flow = state
        .svc_start_flow(
            &ws.id,
            &loaded_yaml,
            serde_json::json!({ "requirement": "桌面闭环" }),
            Some("flow-ui-001".into()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(flow.flow_id, "flow-ui-001");
    assert_eq!(flow.status, "pending");
    assert_eq!(
        state.store.get_node("flow-ui-001", "start").unwrap().status,
        "pending"
    );

    // 5. 编排对话：只读 /status 不得误激活待启动工作流；发送非只读 /recover 后正式激活并解锁 clarify
    let _ = state
        .svc_chat_orchestrator(&ws.id, "flow-ui-001", "/status")
        .await
        .unwrap();
    assert_eq!(
        state.store.get_flow("flow-ui-001").unwrap().status,
        "pending"
    );
    assert_eq!(
        state.store.get_node("flow-ui-001", "start").unwrap().status,
        "pending"
    );
    let _ = state
        .svc_chat_orchestrator(&ws.id, "flow-ui-001", "/recover")
        .await
        .unwrap();
    let chat = state
        .svc_chat_orchestrator(&ws.id, "flow-ui-001", "/status")
        .await
        .unwrap();
    assert!(chat.content.contains("clarify"));
    assert_eq!(
        state.store.get_flow("flow-ui-001").unwrap().status,
        "running"
    );
    assert_eq!(
        state.store.get_node("flow-ui-001", "start").unwrap().status,
        "running"
    );

    // 6. 使用 stub runtime 通过本地 IPC 登记 PRD 并由节点 Agent 主动发起 Gerrit Review 人工审核
    let draft = dir.path().join("ui_prd.md");
    std::fs::write(&draft, "# PRD\n## 1. 背景\n通过桌面端触发执行\n").unwrap();
    let review_ipc = serde_json::to_string(&zf_contracts::ipc::IpcCommand::ReviewSubmit {
        artifact_key: "clarify.prd".into(),
        patchset_version: None,
        title: None,
        wait: false,
    })
    .unwrap();
    let prompt = format!(
        "[SIM:REGISTER:prd:{}]\n[SIM:IPC:{}]",
        draft.display(),
        review_ipc
    );
    state
        .svc_execute_node_with_runtime(&ws.id, "flow-ui-001", "clarify", &prompt, Some("stub"))
        .await
        .unwrap();

    let detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(detail.flow.status, "waiting_approval");
    assert_eq!(detail.artifacts.len(), 1);
    assert!(detail.readme_md.contains("快速校验流"));

    // 7. 审批中心通过 Gerrit Review（生成不可变人工审核交付件，回到 running）-> 节点主动收口并验收完成
    let pending = state.svc_list_approvals(Some("flow-ui-001")).unwrap();
    assert_eq!(pending.len(), 1);
    let diff = state
        .svc_get_artifact_diff(&ws.id, "flow-ui-001", "clarify.prd", Some(0), Some(1))
        .await
        .unwrap();
    assert!(diff.contains("+通过桌面端触发执行"));

    let preview = state
        .svc_get_artifact_preview(&ws.id, "flow-ui-001", "clarify.prd", Some(1))
        .await
        .unwrap();
    assert_eq!(preview.encoding, "utf8");
    assert_eq!(preview.artifact_type, "markdown");
    assert_eq!(preview.mime, "text/markdown");
    assert!(!preview.truncated);
    assert!(preview.content.contains("通过桌面端触发执行"));

    state
        .svc_submit_approval(
            &ws.id,
            &pending[0].approval_id,
            ApprovalVerdict::Approve {
                summary: Some("桌面评审通过".into()),
                resolve_open_blockers: false,
            },
        )
        .await
        .unwrap();

    // v5：人工审核通过仅生成人工审核交付件并恢复节点为 running，由节点 Agent 主动收口后再验收推进
    let (eng, _) = state.get_workspace_services(&ws.id).await.unwrap();
    assert_eq!(
        state.store.get_node("flow-ui-001", "clarify").unwrap().status,
        "running"
    );
    let report_out = eng
        .report_node_completion(
            "flow-ui-001",
            "clarify",
            "next",
            "PRD 已通过桌面评审",
            vec!["clarify.prd".into()],
            serde_json::json!({}),
        )
        .unwrap();
    assert!(report_out.completion.is_some());
    eng.complete_node("flow-ui-001", "clarify").unwrap();

    let final_detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(final_detail.nodes.iter().find(|n| n.node_key == "clarify").unwrap().status, "completed");
    assert_eq!(final_detail.nodes.iter().find(|n| n.node_key == "end").unwrap().status, "ready");
    assert!(!final_detail.edges.is_empty());

    eng.complete_node("flow-ui-001", "end").unwrap();
    let completed_detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(completed_detail.flow.status, "completed");

    // 7a. 校验编排会话退回与停止能力（前文发送 3 轮本地指令：/status、/recover、/status，共 6 条消息）
    // Phase 3A 红线：stub 运行时声明 rewind=none，必须诚实拒绝回退并完整保留 6 条记录，严禁假回退删库
    let orch_msgs = state
        .svc_list_transcripts("flow-ui-001", Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_msgs.len(), 6);
    let revert_err = state
        .svc_revert_orchestrator_turn(&ws.id, "flow-ui-001", orch_msgs[0].id)
        .await
        .expect_err("stub(rewind=none) 必须诚实拒绝回退，严禁降级仅删本地记录");
    assert!(
        revert_err.contains("rewind=none") || revert_err.contains("不支持原生会话回退"),
        "unexpected revert_err: {revert_err}"
    );
    let orch_msgs_after = state
        .svc_list_transcripts("flow-ui-001", Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_msgs_after.len(), 6, "拒绝回退后 SQLite 对话记录必须完整保留");
    let _ = state
        .svc_interrupt_orchestrator(&ws.id, "flow-ui-001")
        .await
        .unwrap();

    // 7b. 归档（含打包 .tar.zst）、恢复与删除工作流 + 市场工作流删除
    let archived = state.svc_archive_flow(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(archived.status, "archived");
    assert!(ws_dir.join(".zeroflow/archives/flow-ui-001.tar.zst").is_file());
    assert!(ws_dir.join(".zeroflow/archives/flow-ui-001.manifest.json").is_file());
    let unarchived = state.svc_unarchive_flow(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(unarchived.status, "completed");

    let flow_to_del = state
        .svc_start_flow(
            &ws.id,
            custom_yaml,
            serde_json::json!({ "requirement": "待删除测试流" }),
            Some("flow-ui-del".into()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(flow_to_del.flow_id, "flow-ui-del");
    state.svc_delete_flow(&ws.id, "flow-ui-del").await.unwrap();
    let flows_after_del = state.svc_list_flows(&ws.id).unwrap();
    assert!(!flows_after_del.iter().any(|f| f.flow_id == "flow-ui-del"));

    state.svc_market_delete_workflow("quick-check", "1.0.0").unwrap();
    let catalog_after_del = state.svc_market_search("quick-check").unwrap();
    assert!(catalog_after_del.is_empty());

    // 8. 插件列表与运行时扫描分离（过滤本机不支持的运行时）
    let plugins = state.svc_list_plugins();
    assert!(plugins.iter().any(|p| p.name == "zf.runtime.claude"));
    assert!(plugins.iter().any(|p| p.name == "zf.runtime.codex"));
    assert!(plugins.iter().any(|p| p.name == "zf.hook.builtin"));

    let scanned = state.svc_scan_local_runtimes().await.unwrap();
    assert!(scanned
        .iter()
        .all(|r| r.scan.as_ref().is_some_and(|s| s.online || s.binary_path.is_some())));

    // 8b. 禁用运行时功能验证：禁用后状态为 disabled，且不可被执行
    let disabled_codex = state
        .svc_save_runtime_config(RuntimeConfigInput {
            runtime_id: "codex".into(),
            display_name: None,
            enabled: false,
            binary_path: None,
            default_model: None,
            default_reasoning_effort: None,
            env: BTreeMap::new(),
            extra_args: vec![],
            rescan: false,
        })
        .await
        .unwrap();
    assert!(!disabled_codex.enabled);
    assert_eq!(disabled_codex.status, "disabled");

    // 9. 公共 Skills 导入/删除管理（保存于 ~/.zeroflow/skills）+ MCP + 工作空间配置 + Agent 富配置
    let ext_skill_dir = dir.path().join("external_skills").join("rust-strict");
    std::fs::create_dir_all(&ext_skill_dir).unwrap();
    std::fs::write(
        ext_skill_dir.join("SKILL.md"),
        "---\nname: Rust Strict\ndescription: 严格 Rust 规范\n---\n# Rust Strict\nNo unwrap in prod.\n",
    )
    .unwrap();
    let imported_sk = state
        .svc_import_skill_from_path(&ext_skill_dir.display().to_string())
        .unwrap();
    assert_eq!(imported_sk.id, "rust-strict");
    assert_eq!(imported_sk.source, "zeroflow");
    assert!(state.skills_dir().join("rust-strict/SKILL.md").is_file());
    state
        .svc_save_shared_mcp(SharedMcpInput {
            id: "docs-mcp".into(),
            name: "Docs MCP".into(),
            description: "文档查询".into(),
            transport: "stdio".into(),
            command: Some("npx".into()),
            args: vec!["-y".into(), "docs-mcp".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            enabled: true,
            tags: vec!["docs".into()],
        })
        .unwrap();

    let updated_ws = state
        .svc_update_workspace_config(WorkspaceConfigInput {
            workspace_id: ws.id.clone(),
            name: "测试工程".into(),
            max_concurrency: 4,
            skills: vec!["rust-strict".into()],
            mcps: vec!["docs-mcp".into()],
            hooks: vec!["ws-lint".into()],
            cli_tools: vec!["cargo".into()],
            env: BTreeMap::from([("WS_FLAG".into(), "1".into())]),
        })
        .unwrap();
    assert_eq!(updated_ws.name, "测试工程");
    assert_eq!(updated_ws.max_concurrency, 4);
    assert!(updated_ws.default_model.is_none());
    assert!(updated_ws.default_reasoning_effort.is_none());

    state
        .svc_save_runtime_config(RuntimeConfigInput {
            runtime_id: "codex".into(),
            display_name: None,
            enabled: true,
            binary_path: None,
            default_model: Some("gpt-6.2-sol".into()),
            default_reasoning_effort: Some("high".into()),
            env: BTreeMap::from([("RT_FLAG".into(), "on".into())]),
            extra_args: vec![],
            rescan: false,
        })
        .await
        .unwrap();

    let saved_agent = state
        .svc_save_agent(AgentProfileInput {
            id: "custom-dev".into(),
            name: "Rust 专家".into(),
            description: "负责核心 Rust 模块".into(),
            role_kind: "executor".into(),
            runtime_id: Some("codex".into()),
            model_id: None,
            reasoning_effort: Some("xhigh".into()),
            skills: vec!["zf-core".into()],
            mcps: vec![],
            hooks: vec![AgentHookConfig {
                id: "cargo-fmt".into(),
                kind: AgentHookKind::Command,
                event: "PostToolUse".into(),
                matcher: "Edit|Write".into(),
                command: "cargo fmt --check".into(),
                timeout_ms: Some(15_000),
                enabled: true,
            }],
            cli_tools: vec!["rustc".into()],
            tools_policy: ToolsPolicy::default(),
            env: BTreeMap::from([("AGENT_FLAG".into(), "yes".into())]),
            system_prompt: "严格遵循 Rust 规范。".into(),
        })
        .unwrap();
    assert!(saved_agent.mcps.contains(&"zeroflow-ui".to_string()));

    let merged = state
        .svc_preview_merged_agent_config(&ws.id, "custom-dev")
        .unwrap();
    assert_eq!(merged.runtime, "codex");
    assert_eq!(merged.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(merged.reasoning_effort.as_deref(), Some("xhigh"));
    assert!(merged.skills.contains(&"rust-strict".to_string()));
    assert!(merged.skills.contains(&"zf-core".to_string()));
    assert!(merged.mcp.contains(&"docs-mcp".to_string()));
    assert!(merged.mcp.contains(&"zeroflow-ui".to_string()));
    assert!(merged.hooks.contains(&"protect-zeroflow-dir".to_string()));
    assert_eq!(merged.custom_hooks.len(), 1);
    assert!(merged.cli.contains(&"cargo".to_string()));
    assert!(merged.cli.contains(&"rustc".to_string()));
    assert_eq!(merged.env.get("WS_FLAG").map(String::as_str), Some("1"));
    assert_eq!(merged.env.get("RT_FLAG").map(String::as_str), Some("on"));
    assert_eq!(merged.env.get("AGENT_FLAG").map(String::as_str), Some("yes"));

    // 验证同步落盘：agents / mcp / hooks，以及删除导入的 Skill 会同步清理磁盘目录
    assert!(state.agents_dir().join("custom-dev.md").is_file());
    let mcp_json = std::fs::read_to_string(state.mcp_dir().join("servers.json")).unwrap();
    assert!(mcp_json.contains("docs-mcp"));
    let hooks_json = std::fs::read_to_string(state.hooks_dir().join("hooks.json")).unwrap();
    assert!(hooks_json.contains("cargo-fmt"));

    state.svc_delete_shared_skill("rust-strict").unwrap();
    assert!(!state.skills_dir().join("rust-strict").exists());

    state.shutdown().await;
}

#[tokio::test]
#[ignore = "Requires live local claude and codex CLIs on the host machine"]
async fn live_local_runtimes_real_scan_smoke() {
    let dir = tempfile::tempdir().unwrap();
    let app_dir = dir.path().join("app-data");
    let state = DesktopAppState::boot(app_dir, repo_root())
        .await
        .expect("DesktopAppState::boot");

    let scanned = state.svc_scan_local_runtimes().await.expect("scan local runtimes");
    assert!(scanned.len() <= 4);

    for rt in &scanned {
        let scan = rt.scan.as_ref();
        println!(
            "runtime={} status={} online={} auth={} override_bin={:?} scanned_bin={:?} ver={:?} account={:?} models={}",
            rt.runtime_id,
            rt.status,
            scan.map(|s| s.online).unwrap_or(false),
            scan.map(|s| s.authenticated).unwrap_or(false),
            rt.binary_path,
            scan.and_then(|s| s.binary_path.clone()),
            scan.and_then(|s| s.cli_version.clone()),
            scan.and_then(|s| s.account_label.clone()),
            scan.map(|s| s.models.len()).unwrap_or(0),
        );
        if let Some(m) = scan.and_then(|s| s.models.first()) {
            println!(
                "  sample_model={} display={} ctx={} default={} def_effort={:?} efforts={:?}",
                m.id,
                m.display_name,
                m.context_window,
                m.is_default,
                m.default_reasoning_effort,
                m.supported_reasoning_efforts,
            );
        }

        if rt.status == "ready" {
            let s = scan.expect("ready runtime must have scan info");
            assert!(
                !s.models.is_empty(),
                "ready runtime {} must have live discovered models",
                rt.runtime_id
            );
            assert!(
                s.binary_path.is_some(),
                "ready runtime {} must record discovered scan.binary_path",
                rt.runtime_id
            );
        }
        if matches!(
            rt.runtime_id.as_str(),
            "opencode" | "agy" | "qoder" | "codebuddy" | "pi" | "grok-build" | "dsh"
        ) && rt.status == "offline"
        {
            assert!(
                scan.map(|s| s.models.is_empty()).unwrap_or(true),
                "offline runtime {} must not fabricate models",
                rt.runtime_id
            );
        }
    }

    state.shutdown().await;
}

#[tokio::test]
async fn builtin_workflow_cannot_be_overwritten_but_can_be_forked_and_renamed() {
    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    let state = DesktopAppState::boot(app_data, repo_root()).await.unwrap();

    // 1. 尝试直接覆盖发布内置工作流 ID 必须被拒绝
    let builtin_yaml = state.svc_market_get_yaml("superpowers", None).unwrap();
    let err = state
        .svc_market_publish_from_yaml(MarketPublishParams {
            id: "superpowers",
            name: "篡改后的内置流",
            version: "7.0.0",
            description: "不应允许覆盖",
            tags: vec!["studio".into()],
            workflow_yaml: &builtin_yaml,
            layout_json: None,
        })
        .unwrap_err();
    assert!(
        err.contains("内置工作流") && err.contains("只读") && err.contains("派生"),
        "unexpected error: {err}"
    );

    // 2. 重命名内置工作流并按编排器规范化 agent 标识后，可自动打包配套 agents 与 templates 发布为自定义工作流
    let forked_yaml = builtin_yaml
        .replace("id: superpowers", "id: superpowers-custom")
        .replace("name: Superpowers 工程研发交付流", "name: Superpowers 工程研发交付流 (自定义)")
        .replace("version: 7.0.0", "version: 1.0.0")
        .replace("agent: agents/triage-guide.md", "agent: triage-guide")
        .replace("agent: agents/architect-designer.md", "agent: architect-designer")
        .replace("agent: agents/plan-architect.md", "agent: plan-architect")
        .replace("agent: agents/tdd-implementer.md", "agent: tdd-implementer")
        .replace("agent: agents/code-reviewer.md", "agent: code-reviewer")
        .replace("agent: agents/root-cause-debugger.md", "agent: root-cause-debugger")
        .replace("agent: agents/release-finisher.md", "agent: release-finisher")
        .replace("agent: agents/rsi-analyst.md", "agent: rsi-analyst");

    let published = state
        .svc_market_publish_from_yaml(MarketPublishParams {
            id: "superpowers-custom",
            name: "Superpowers 工程研发交付流 (自定义)",
            version: "1.0.0",
            description: "基于内置模板派生",
            tags: vec!["studio".into()],
            workflow_yaml: &forked_yaml,
            layout_json: None,
        })
        .unwrap();
    assert_eq!(published.id, "superpowers-custom");
    assert!(!published.tags.iter().any(|t| t == "builtin" || t == "official"));

    let loaded_v1 = state
        .svc_market_get_yaml("superpowers-custom", Some("1.0.0"))
        .unwrap();
    assert!(loaded_v1.contains("Superpowers 工程研发交付流 (自定义)"));

    // 3. 同版本再次发布应立即刷新本地持久化缓存，不能返回旧 YAML
    let updated_yaml = forked_yaml.replace(
        "Superpowers 工程研发交付流 (自定义)",
        "Superpowers 工程研发交付流 v2",
    );
    state
        .svc_market_publish_from_yaml(MarketPublishParams {
            id: "superpowers-custom",
            name: "Superpowers 工程研发交付流 v2",
            version: "1.0.0",
            description: "更新后的版本",
            tags: vec!["studio".into()],
            workflow_yaml: &updated_yaml,
            layout_json: None,
        })
        .unwrap();
    let loaded_v2 = state
        .svc_market_get_yaml("superpowers-custom", Some("1.0.0"))
        .unwrap();
    assert!(loaded_v2.contains("Superpowers 工程研发交付流 v2"));

    state.shutdown().await;
}

#[tokio::test]
async fn chat_attachments_and_images_persist_cleanly_and_pass_to_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("att_ws");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let state = DesktopAppState::boot_with_extra_plugins(
        app_data,
        repo_root(),
        &[("zf.test.stub", &stub_runtime::PLUGIN)],
    )
    .await
    .unwrap();
    let ws = state
        .svc_register_workspace("附件测试仓", &ws_dir.display().to_string())
        .unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: att-test-flow
name: 附件与图片测试流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: clarify
    order: 1
    name: 需求确认
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
"#;
    let flow = state
        .svc_start_flow(
            &ws.id,
            wf_yaml,
            serde_json::json!({}),
            Some("flow-att-001".into()),
            None,
        )
        .await
        .unwrap();

    // ".claude.json" -> "{\"ok\":true}\n" base64 = "eyJvayI6dHJ1ZX0K"
    // 1x1 PNG bytes base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
    let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let json_b64 = "eyJvayI6dHJ1ZX0K";
    let thumb_url = format!("data:image/png;base64,{png_b64}");

    let reply = state
        .svc_chat_orchestrator_with_attachments(
            &ws.id,
            &flow.flow_id,
            "分析下这个文件和截图 [SIM:ECHO]",
            &[
                ChatAttachmentInput {
                    id: "att-json-1".into(),
                    name: ".claude.json".into(),
                    mime: "application/json".into(),
                    size: 12,
                    data_base64: json_b64.into(),
                    width: None,
                    height: None,
                    thumbnail_data_url: None,
                },
                ChatAttachmentInput {
                    id: "att-img-1".into(),
                    name: "screenshot.png".into(),
                    mime: "image/png".into(),
                    size: 68,
                    data_base64: png_b64.into(),
                    width: Some(1280),
                    height: Some(720),
                    thumbnail_data_url: Some(thumb_url.clone()),
                },
            ],
            Some("stub"),
            None,
            None,
        )
        .await
        .unwrap();

    // 1. Runtime (zf.test.stub) 必须收到结构化文件与图片附件
    assert!(
        reply.content.contains("file:.claude.json") && reply.content.contains("image:screenshot.png"),
        "runtime reply missing attachments: {}",
        reply.content
    );

    // 2. 人类消息记录中 content 必须纯净，不含 [files:...] 或 --- .claude.json --- 原始拼接
    let transcripts = state
        .svc_list_transcripts(&flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    let human = transcripts.iter().find(|t| t.role == "human").unwrap();
    assert_eq!(human.content, "分析下这个文件和截图 [SIM:ECHO]");
    assert!(!human.content.contains("[files:"));
    assert!(!human.content.contains("--- .claude.json ---"));

    let meta: serde_json::Value = serde_json::from_str(&human.metadata_json).unwrap();
    let atts = meta["attachments"].as_array().unwrap();
    assert_eq!(atts.len(), 2);
    assert_eq!(atts[0]["name"], ".claude.json");
    assert_eq!(atts[0]["kind"], "text");
    assert_eq!(atts[1]["name"], "screenshot.png");
    assert_eq!(atts[1]["kind"], "image");
    assert_eq!(atts[1]["width"], 1280);
    assert_eq!(atts[1]["height"], 720);
    assert_eq!(atts[1]["thumbnail_data_url"], thumb_url);

    let json_rel = atts[0]["relative_path"].as_str().unwrap();
    let img_rel = atts[1]["relative_path"].as_str().unwrap();
    assert!(json_rel.starts_with("attachments/"));
    assert!(img_rel.starts_with("attachments/"));

    // 3. 文件必须真实物化在工作区镜像 `.zeroflow/flows/<flow_id>/attachments/...` 供所有外部 CLI Runtime 读取
    assert!(ws_dir
        .join(".zeroflow/flows")
        .join(&flow.flow_id)
        .join(json_rel)
        .is_file());
    assert!(ws_dir
        .join(".zeroflow/flows")
        .join(&flow.flow_id)
        .join(img_rel)
        .is_file());

    // 4. 预览 RPC 能正确读回 UTF-8 文本与 Base64 原图，且严格拦截目录穿越
    let json_preview = state
        .svc_get_chat_attachment(&ws.id, &flow.flow_id, json_rel)
        .await
        .unwrap();
    assert_eq!(json_preview.encoding, "utf8");
    assert_eq!(json_preview.content, "{\"ok\":true}\n");

    let img_preview = state
        .svc_get_chat_attachment(&ws.id, &flow.flow_id, img_rel)
        .await
        .unwrap();
    assert_eq!(img_preview.encoding, "base64");
    assert_eq!(img_preview.mime, "image/png");
    assert_eq!(img_preview.content, png_b64);

    let traversal_err = state
        .svc_get_chat_attachment(&ws.id, &flow.flow_id, "../flow.yaml")
        .await
        .unwrap_err();
    assert!(traversal_err.contains("非法"));

    // 5. Phase 3A 红线：stub 运行时声明 supports_fork=false，svc_fork_orchestrator_turn 必须诚实拒绝，严禁伪造本地拷贝分叉
    let fork_err = state
        .svc_fork_orchestrator_turn(&ws.id, &flow.flow_id, reply.id)
        .await
        .expect_err("stub(supports_fork=false) 必须诚实拒绝原生分叉");
    assert!(
        fork_err.contains("supports_fork=false") || fork_err.contains("不支持原生会话分叉"),
        "unexpected fork_err: {fork_err}"
    );

    state.shutdown().await;
}

#[tokio::test]
async fn suspended_approval_records_tool_result_transcript_instead_of_human() {
    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("workspace");
    std::fs::create_dir_all(&ws_dir).unwrap();
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();

    let state = DesktopAppState::boot_with_extra_plugins(
        app_data,
        repo_root,
        &[("zf.test.stub", &stub_runtime::PLUGIN)],
    )
    .await
    .unwrap();
    let ws = state
        .svc_register_workspace("审批工具消息测试", &ws_dir.display().to_string())
        .unwrap();

    let yaml = r#"
schema: zeroflow/v1
id: approval-tool-msg
name: Approval Tool Message Test
version: 0.1.0
orchestrator:
  runtime: stub
nodes:
  - id: dev-tasks
    order: 1
    name: Dev Tasks
    agent: zf.core/worker
    runtime: stub
"#;
    let flow = state
        .svc_start_flow(
            &ws.id,
            yaml,
            serde_json::json!({}),
            Some("flow-apr-tool-01".into()),
            None,
        )
        .await
        .unwrap();
    let (engine, _) = state.get_workspace_services(&ws.id).await.unwrap();
    let apr = engine
        .approvals()
        .create_approval(
            &flow.flow_id,
            "_orchestrator",
            zf_contracts::model::ApprovalKind::Question,
            zf_contracts::model::ApprovalPayload::Question {
                questions: vec![],
                title: "故障恢复决策".into(),
                prompt: "请选择后续处理方式".into(),
                fields: vec![],
            },
            Some("sess-orch-suspended"),
        )
        .unwrap();

    let resolved = state
        .svc_submit_approval(
            &ws.id,
            &apr.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({
                    "recovery": "暂停工作流，等待运行时维护"
                }),
                notes: Default::default(),
            },
        )
        .await
        .unwrap();
    assert_eq!(resolved.approval_id, apr.approval_id);

    let transcripts = state
        .svc_list_transcripts(&flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        transcripts.iter().all(|t| t.role != "human"),
        "超窗挂起后的审批结果不应生成 human 人类消息: {transcripts:?}"
    );
    let tool_msg = transcripts
        .iter()
        .find(|t| t.role == "tool_result")
        .expect("应落盘一条 tool_result 工具消息");
    let meta: serde_json::Value = serde_json::from_str(&tool_msg.metadata_json).unwrap();
    assert_eq!(meta["approval_result"], true);
    assert_eq!(meta["approval_id"], apr.approval_id);
    assert_eq!(meta["tool_name"], "mcp__zeroflow-ui__zf_ask");
    assert_eq!(meta["work_entries"][0]["entry_kind"], "tool");
    assert!(tool_msg.content.contains("暂停工作流，等待运行时维护"));

    state.shutdown().await;
}

#[tokio::test]
async fn asset_market_namespace_isolation_import_export_and_readonly_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let data_a = dir.path().join("instance_a");
    let data_b = dir.path().join("instance_b");
    let state_a = DesktopAppState::boot(data_a, repo_root()).await.unwrap();

    // 1. 官方资产插件出现在 plugins (category = "asset")，包含 superpowers 与 research-synthesis（旧版官方插件已下线）
    let plugins_a = state_a.svc_list_plugins();
    let asset_plugins: Vec<_> = plugins_a.iter().filter(|p| p.category == "asset").collect();
    assert!(asset_plugins.iter().any(|p| p.name == "superpowers"));
    assert!(asset_plugins.iter().any(|p| p.name == "research-synthesis"));
    assert!(!asset_plugins.iter().any(|p| p.name == "feature-delivery"));
    assert!(!asset_plugins.iter().any(|p| p.name == "hotfix-triage"));

    let catalog_a = state_a.svc_asset_market_catalog("").unwrap();
    assert!(catalog_a
        .workflows
        .iter()
        .any(|w| w.id == "superpowers:superpowers" && w.readonly));
    assert!(catalog_a
        .agents
        .iter()
        .any(|a| a.id == "superpowers:tdd-implementer" && a.readonly));

    // 2. 官方插件资产严格只读：禁止修改/删除插件 Agent、禁止覆写/单删插件工作流、禁止自定义 ID 含 `:`
    let sp_dev = state_a
        .svc_list_agents()
        .unwrap()
        .into_iter()
        .find(|a| a.id == "superpowers:tdd-implementer")
        .unwrap();
    assert!(state_a
        .svc_save_agent(AgentProfileInput {
            id: sp_dev.id.clone(),
            name: "被篡改".into(),
            description: String::new(),
            role_kind: "executor".into(),
            runtime_id: None,
            model_id: None,
            reasoning_effort: None,
            skills: vec![],
            mcps: vec![],
            hooks: vec![],
            cli_tools: vec![],
            tools_policy: ToolsPolicy::default(),
            env: BTreeMap::new(),
            system_prompt: "hack".into(),
        })
        .is_err());
    assert!(state_a.svc_delete_agent(&sp_dev.id).is_err());
    assert!(state_a
        .svc_save_agent(AgentProfileInput {
            id: "bad:name".into(),
            name: "Bad".into(),
            description: String::new(),
            role_kind: "executor".into(),
            runtime_id: None,
            model_id: None,
            reasoning_effort: None,
            skills: vec![],
            mcps: vec![],
            hooks: vec![],
            cli_tools: vec![],
            tools_policy: ToolsPolicy::default(),
            env: BTreeMap::new(),
            system_prompt: "bad".into(),
        })
        .is_err());
    assert!(state_a
        .svc_market_delete_workflow("superpowers:superpowers", "7.0.0")
        .is_err());
    assert!(state_a
        .svc_market_save_package_file("superpowers", "7.0.0", "agents/hack.md", "# no")
        .is_err());

    // 3. 创建本地自定义 Skill + MCP + Agent (含 Command Hook) + Workflow，打包导出为自包含 `.zfw`
    let sk_dir = dir.path().join("custom_sk").join("sec-audit");
    std::fs::create_dir_all(&sk_dir).unwrap();
    std::fs::write(
        sk_dir.join("SKILL.md"),
        "---\nname: Sec Audit\ndescription: 安全审计指南\n---\n# Security Audit\n",
    )
    .unwrap();
    state_a
        .svc_import_skill_from_path(&sk_dir.display().to_string())
        .unwrap();
    state_a
        .svc_save_shared_mcp(SharedMcpInput {
            id: "sec-mcp".into(),
            name: "Sec MCP".into(),
            description: "安全工具".into(),
            transport: "stdio".into(),
            command: Some("node".into()),
            args: vec!["server.js".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
            enabled: true,
            tags: vec!["security".into()],
        })
        .unwrap();
    state_a
        .svc_save_agent(AgentProfileInput {
            id: "sec-reviewer".into(),
            name: "安全审查员".into(),
            description: "执行安全审计".into(),
            role_kind: "executor".into(),
            runtime_id: None,
            model_id: None,
            reasoning_effort: None,
            skills: vec!["sec-audit".into()],
            mcps: vec!["sec-mcp".into()],
            hooks: vec![AgentHookConfig {
                id: "sec-hook".into(),
                kind: AgentHookKind::Command,
                event: "PreToolUse".into(),
                matcher: "Bash".into(),
                command: "echo sec-check".into(),
                timeout_ms: Some(5000),
                enabled: true,
            }],
            cli_tools: vec!["zf".into()],
            tools_policy: ToolsPolicy::default(),
            env: BTreeMap::new(),
            system_prompt: "你负责执行安全审查。".into(),
        })
        .unwrap();
    let custom_wf_yaml = r#"
schema: zeroflow/v1
id: sec-flow
name: 安全检查流
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
nodes:
  - id: scan
    order: 1
    name: 安全扫描
    agent: sec-reviewer
"#;
    state_a
        .svc_market_publish_from_yaml(MarketPublishParams {
            id: "sec-flow",
            name: "安全检查流",
            version: "1.0.0",
            description: "自定义安全流",
            tags: vec!["security".into()],
            workflow_yaml: custom_wf_yaml,
            layout_json: None,
        })
        .unwrap();

    // 同时创建一个自定义交付模板，验证打包导出附加模板与导入后模板只读投影闭环
    let created_tpl = state_a
        .svc_upsert_shared_template(zf_workbench::SharedTemplateInput {
            id: "sec-report".into(),
            content_md: "---\ntitle: 安全审计报告模板\ndescription: 安全审计交付件统一结构\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - \"## 1. 风险清单\"\n---\n# 安全审计报告\n\n## 1. 风险清单\n"
                .into(),
        })
        .unwrap();
    assert_eq!(created_tpl.id, "sec-report");
    assert_eq!(created_tpl.category, "verification");
    assert_eq!(created_tpl.required_frontmatter, vec!["title", "status"]);
    assert_eq!(created_tpl.required_sections, vec!["## 1. 风险清单"]);

    // 校验从本地文件导入模板
    let import_tpl_file = dir.path().join("arch-adr.md");
    std::fs::write(
        &import_tpl_file,
        "---\ntitle: 架构决策记录 (ADR)\ncategory: design\n---\n# ADR\n",
    )
    .unwrap();
    let imported_tpls = state_a
        .svc_import_template_from_path(&import_tpl_file.display().to_string())
        .unwrap();
    assert_eq!(imported_tpls.len(), 1);
    assert_eq!(imported_tpls[0].id, "arch-adr");
    assert_eq!(imported_tpls[0].category, "design");

    let exported_path = dir.path().join("sec-suite-1.0.0.zfw");
    let export_res = state_a
        .svc_export_custom_asset_plugin(zf_workbench::ExportCustomAssetPluginInput {
            plugin_id: "sec-suite".into(),
            name: "安全套件".into(),
            version: "1.0.0".into(),
            description: "自包含安全资产插件".into(),
            tags: vec!["security".into()],
            workflow_ids: vec!["sec-flow".into()],
            agent_ids: vec!["sec-reviewer".into()],
            extra_skill_ids: vec![],
            extra_mcp_ids: vec![],
            extra_template_ids: vec!["sec-report".into()],
            extra_hooks: vec![],
            output_path: exported_path.display().to_string(),
        })
        .unwrap();
    assert_eq!(export_res.workflow_count, 1);
    assert_eq!(export_res.agent_count, 1);
    assert_eq!(export_res.skill_count, 1);
    assert_eq!(export_res.mcp_count, 1);
    assert_eq!(export_res.template_count, 1);
    assert!(export_res.hook_count >= 1);
    assert!(exported_path.is_file());

    // 4. 在全新的空白实例 B 导入该 `.zfw`，验证完全自包含、命名空间隔离、只读保护与启停/卸载闭环
    let state_b = DesktopAppState::boot(data_b, repo_root()).await.unwrap();
    let imported = state_b
        .svc_import_asset_plugin(&exported_path.display().to_string(), false)
        .unwrap();
    assert_eq!(imported.plugin_id, "sec-suite");
    assert_eq!(imported.origin, "imported");
    assert_eq!(imported.template_count, 1);
    let catalog_b = state_b.svc_asset_market_catalog("").unwrap();
    let imported_tpl = catalog_b
        .templates
        .iter()
        .find(|t| t.id == "sec-suite:sec-report")
        .expect("导入后应自动投影命名空间模板");
    assert!(imported_tpl.readonly);
    assert!(state_b.svc_delete_shared_template("sec-suite:sec-report").is_err());
    assert_eq!(imported.workflow_count, 1);
    assert_eq!(imported.agent_count, 1);
    assert_eq!(imported.skill_count, 1);
    assert_eq!(imported.mcp_count, 1);
    assert!(imported.hook_count >= 1);

    // 确认在实例 B 插件列表中可见（category = "asset"）
    assert!(state_b
        .svc_list_plugins()
        .iter()
        .any(|p| p.category == "asset" && p.name == "sec-suite" && p.state == "Active"));

    // 确认命名空间资产可见且不可直接编辑或单删
    let cat_b = state_b.svc_asset_market_catalog("sec-suite").unwrap();
    assert!(cat_b
        .workflows
        .iter()
        .any(|w| w.id == "sec-suite:sec-flow" && w.readonly));
    assert!(cat_b
        .agents
        .iter()
        .any(|a| a.id == "sec-suite:sec-reviewer" && a.readonly));
    assert!(state_b.svc_delete_agent("sec-suite:sec-reviewer").is_err());
    assert!(state_b.svc_delete_shared_skill("sec-suite:sec-audit").is_err());
    assert!(state_b.svc_delete_shared_mcp("sec-suite:sec-mcp").is_err());
    assert!(state_b
        .svc_market_save_package_file("sec-suite", "1.0.0", "agents/x.md", "# no")
        .is_err());

    // 确认停用后命名空间工作流与智能体暂时下线，重新启用后恢复
    state_b.svc_toggle_asset_plugin("sec-suite", false).unwrap();
    let cat_disabled = state_b.svc_asset_market_catalog("sec-suite").unwrap();
    assert!(cat_disabled.workflows.is_empty());
    assert!(cat_disabled.agents.is_empty());
    state_b.svc_toggle_asset_plugin("sec-suite", true).unwrap();
    let cat_reenabled = state_b.svc_asset_market_catalog("sec-suite").unwrap();
    assert_eq!(cat_reenabled.workflows.len(), 1);
    assert_eq!(cat_reenabled.agents.len(), 1);

    // 确认 execenv 装配结构化 ExecRequest 时将插件 MCP 的 `:` 转为 `__`，并注入插件 Hooks 与审计清单
    let prep = zf_orchestrator::execenv::prepare_exec_env(zf_orchestrator::execenv::ExecEnvSpec {
        workspace_root: dir.path(),
        templates_and_builtins_root: &repo_root(),
        package_root: Some(std::path::Path::new(&imported.install_dir)),
        socket_endpoint: "pipe://test",
        run_token: "tok",
        flow_id: "f-sec",
        node_key: "scan",
        agent_run_id: None,
        parent_run_id: None,
        eff: &zf_contracts::dsl::EffectiveNodeConfig {
            runtime: "claude-code".into(),
            custom_hooks: vec![AgentHookConfig {
                id: "sec-hook".into(),
                kind: AgentHookKind::Command,
                event: "PreToolUse".into(),
                matcher: "Bash".into(),
                command: "echo sec-check".into(),
                timeout_ms: Some(5000),
                enabled: true,
            }],
            ..Default::default()
        },
        security_floor: &zf_contracts::dsl::SecurityFloor::default(),
        runtime_capabilities: zf_contracts::zeroflow_runtime::types::RuntimeCapability {
            transport: zf_contracts::zeroflow_runtime::types::TransportMode::NativeStream,
            supports_resume: true,
            supports_fork: false,
            supports_followup: true,
            steering: zf_contracts::zeroflow_runtime::types::SteeringMode::InjectLive,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            supports_compact_instructions: false,
            supports_context_usage: false,
            supports_orthogonal_plan: false,
            supports_native_subagents: false,
            supports_stop_subagent: false,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: false,
            skill_delivery: zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: zf_contracts::zeroflow_runtime::types::HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
            rewind: zf_contracts::zeroflow_runtime::types::RewindSupport::None,
            supports_staged_rewind: false,
            side_question: zf_contracts::zeroflow_runtime::types::SideQuestionMode::None,
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
        },
        resolved_skills: &[],
        available_extra_skills: &[],
        resolved_mcps: &[zf_orchestrator::execenv::ResolvedMcpServer {
            id: "sec-suite:sec-mcp".into(),
            transport: "stdio".into(),
            command: Some("node".into()),
            args: vec!["server.js".into()],
            url: None,
            headers: BTreeMap::new(),
            env: BTreeMap::new(),
        }],
        prompt: "scan".into(),
        attachments: vec![],
        upstream_recall_hints: &[],
        playbook_lessons: &[],
        rework_context: None,
        resume_session_id: None,
        node_contract: None,
        role: zf_contracts::dsl::ReminderRole::Executor,
        session_reminders: &[],
        handoff: None,
        inject_plugin_mcp: false,
        extra_options: Vec::new(),
    })
    .unwrap();
    assert!(prep
        .open_spec
        .mcp_servers
        .iter()
        .any(|m| m.id == "sec-suite__sec-mcp" && !m.priority));
    assert!(!prep
        .open_spec
        .mcp_servers
        .iter()
        .any(|m| m.id == "sec-suite:sec-mcp"));
    assert!(prep
        .open_spec
        .hooks
        .iter()
        .any(|h| h.command.contains("echo sec-check")));
    let manifest_txt = std::fs::read_to_string(&prep.manifest_path).unwrap();
    let manifest_json: serde_json::Value = serde_json::from_str(&manifest_txt).unwrap();
    assert_eq!(manifest_json["schema_version"], 1);

    // 确认导出已安装插件与卸载清理闭环
    let re_export = dir.path().join("sec-suite-reexport.zfw");
    let re_res = state_b
        .svc_export_asset_plugin("sec-suite", &re_export.display().to_string())
        .unwrap();
    assert!(re_export.is_file());
    assert_eq!(re_res.agent_count, 1);

    state_b.svc_uninstall_asset_plugin("sec-suite").unwrap();
    assert!(!state_b
        .svc_list_plugins()
        .iter()
        .any(|p| p.category == "asset" && p.name == "sec-suite"));
    assert!(state_b
        .svc_asset_market_catalog("sec-suite")
        .unwrap()
        .agents
        .is_empty());

    // 5. 纯智能体资产插件（无工作流）导入 -> 只读验证 -> 卸载闭环
    let agent_only_dir = dir.path().join("mentor-pack");
    std::fs::create_dir_all(agent_only_dir.join("agents")).unwrap();
    std::fs::write(
        agent_only_dir.join("zfw.toml"),
        "schema = 1\nid = \"mentor-pack\"\nname = \"导师智能体包\"\nversion = \"1.0.0\"\npublisher = \"ed25519:7q3kx2ab\"\n",
    )
    .unwrap();
    std::fs::write(
        agent_only_dir.join("agents/mentor.md"),
        "---\nschema: zeroflow-agent/v1\nid: mentor\nname: 架构导师\n---\n提供架构评审意见。\n",
    )
    .unwrap();
    let ao_imp = state_b
        .svc_import_asset_plugin(&agent_only_dir.display().to_string(), false)
        .unwrap();
    assert_eq!(ao_imp.workflow_count, 0);
    assert_eq!(ao_imp.agent_count, 1);
    assert!(state_b
        .svc_asset_market_catalog("mentor-pack")
        .unwrap()
        .agents
        .iter()
        .any(|a| a.id == "mentor-pack:mentor" && a.readonly));
    state_b.svc_uninstall_asset_plugin("mentor-pack").unwrap();

    state_a.shutdown().await;
    state_b.shutdown().await;
}

#[tokio::test]
async fn boot_cleans_retired_official_plugins_and_preserves_imported_and_vaults() {
    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    std::fs::create_dir_all(&app_data).unwrap();

    // 预先模拟旧版本遗留数据库、安装目录与历史 vault 快照
    let db_path = app_data.join("desktop.db");
    let store = zf_store::Store::open(&db_path).unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    for legacy_id in ["feature-delivery", "hotfix-triage"] {
        let legacy_dir = app_data.join("workflows").join(legacy_id).join("5.0.0");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        std::fs::write(legacy_dir.join("zfw.toml"), "id = \"legacy\"\n").unwrap();
        store
            .upsert_asset_plugin(&zf_store::AssetPluginRecord {
                plugin_id: legacy_id.into(),
                name: legacy_id.into(),
                version: "5.0.0".into(),
                publisher: "zeroflow:official".into(),
                description: "已下线官方插件".into(),
                tags: vec!["official".into()],
                origin: "official".into(),
                enabled: true,
                install_dir: legacy_dir.display().to_string(),
                archive_path: None,
                blake3: "legacy-hash".into(),
                signed: false,
                manifest_json: "{}".into(),
                installed_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_agent(&zf_store::AgentProfileRecord {
                id: format!("{legacy_id}:developer"),
                name: "旧开发智能体".into(),
                description: String::new(),
                role_kind: "executor".into(),
                source: "plugin".into(),
                plugin_id: Some(legacy_id.into()),
                readonly: true,
                runtime_id: None,
                model_id: None,
                reasoning_effort: None,
                skills: vec![],
                mcps: vec![],
                hooks: vec![],
                cli_tools: vec![],
                tools_policy: zf_contracts::agent::ToolsPolicy::default(),
                env: BTreeMap::new(),
                system_prompt: "legacy".into(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_shared_skill(&zf_store::SharedSkillRecord {
                id: format!("{legacy_id}:sp-old"),
                name: "旧技能".into(),
                description: String::new(),
                source: "plugin".into(),
                plugin_id: Some(legacy_id.into()),
                source_path: None,
                content_md: "# old".into(),
                tags: vec!["official".into()],
                enabled: true,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
    }

    // 同时写入一个用户 imported 插件和一个历史 vault 文件，确保不被误删
    let imported_dir = app_data.join("workflows").join("user-pack").join("1.0.0");
    std::fs::create_dir_all(&imported_dir).unwrap();
    std::fs::write(
        imported_dir.join("zfw.toml"),
        "schema = 1\nid = \"user-pack\"\nname = \"用户导入包\"\nversion = \"1.0.0\"\npublisher = \"user\"\n",
    )
    .unwrap();
    store
        .upsert_asset_plugin(&zf_store::AssetPluginRecord {
            plugin_id: "user-pack".into(),
            name: "用户导入包".into(),
            version: "1.0.0".into(),
            publisher: "user".into(),
            description: "不应清理的用户插件".into(),
            tags: vec!["imported".into()],
            origin: "imported".into(),
            enabled: true,
            install_dir: imported_dir.display().to_string(),
            archive_path: None,
            blake3: "user-hash".into(),
            signed: false,
            manifest_json: "{}".into(),
            installed_at: now.clone(),
            updated_at: now.clone(),
        })
        .unwrap();

    let legacy_vault_readme = app_data.join("vaults").join("legacy").join("README.md");
    std::fs::create_dir_all(legacy_vault_readme.parent().unwrap()).unwrap();
    std::fs::write(&legacy_vault_readme, "# legacy flow snapshot").unwrap();
    drop(store);

    // 启动桌面后端，触发 seed_builtin_market 自动同步与下线清理
    let state = DesktopAppState::boot(app_data.clone(), repo_root())
        .await
        .unwrap();

    let plugins = state.store.list_asset_plugins().unwrap();
    assert!(plugins.iter().any(|p| p.plugin_id == "superpowers"));
    assert!(plugins.iter().any(|p| p.plugin_id == "user-pack"));
    assert!(!plugins.iter().any(|p| p.plugin_id == "feature-delivery"));
    assert!(!plugins.iter().any(|p| p.plugin_id == "hotfix-triage"));

    assert!(!app_data.join("workflows/feature-delivery").exists());
    assert!(!app_data.join("workflows/hotfix-triage").exists());
    assert!(imported_dir.is_dir());
    assert!(legacy_vault_readme.is_file());

    let agents = state.svc_list_agents().unwrap();
    assert!(!agents.iter().any(|a| a.id.starts_with("feature-delivery:")));
    assert!(!agents.iter().any(|a| a.id.starts_with("hotfix-triage:")));
    assert!(agents.iter().any(|a| a.id == "superpowers:tdd-implementer"));

    let skills = state.svc_list_shared_skills().unwrap();
    assert!(!skills.iter().any(|s| s.id.starts_with("feature-delivery:")));
    assert!(!skills.iter().any(|s| s.id.starts_with("hotfix-triage:")));

    state.shutdown().await;
}

#[tokio::test]
async fn desktop_backend_runtime_v3_options_permission_and_subagents_e2e() {
    use std::sync::Arc;
    use zf_contracts::zeroflow_runtime::types::{PermissionReplyDecision, PermissionRequestEvent};
    use zf_orchestrator::{
        GatewayPermissionRequest, GatewaySessionKind, PendingPermissionSummary,
        PermissionGatewayOutcome,
    };
    use zf_store::{NewTranscriptItem, SubagentRunRecord};
    use zeroflow_desktop::state::HostHub;

    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data_v3");
    let ws_dir = dir.path().join("repo_v3");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let state = Arc::new(
        DesktopAppState::boot_with_extra_plugins(
            app_data,
            repo_root(),
            &[("zf.test.stub", &stub_runtime::PLUGIN)],
        )
        .await
        .unwrap(),
    );
    let hub = HostHub::new(Arc::clone(&state));

    // 1. 扫描 stub 运行时，验证 RuntimeViewDto.scan 与 SQLite cached_scan_json 完整保留 v3 能力与原生权限模式
    let scanned = state.svc_scan_runtime("stub").await.unwrap();
    let scan_info = scanned.scan.as_ref().expect("扫描后应存在 RuntimeInfoDto");
    assert_eq!(scan_info.default_permission_mode.as_deref(), Some("default"));
    assert_eq!(scan_info.permission_modes.len(), 2);
    assert_eq!(scan_info.permission_modes[0].id, "default");
    assert_eq!(scan_info.permission_modes[1].id, "acceptEdits");
    assert!(scan_info.capabilities.supports_live_option_update);
    assert_eq!(scan_info.capabilities.steering, "inject-live");

    // 验证从 SQLite cached_scan_json 重新读取列表后 v3 字段无损保留
    let reloaded = state
        .svc_list_runtime_configs()
        .unwrap()
        .into_iter()
        .find(|r| r.runtime_id == "stub")
        .expect("应能从持久化配置列表读回 stub 运行时");
    let reloaded_scan = reloaded.scan.expect("cached_scan_json 应反序列化成功");
    assert_eq!(reloaded_scan.permission_modes.len(), 2);
    assert_eq!(
        reloaded_scan.default_permission_mode.as_deref(),
        Some("default")
    );
    assert!(reloaded_scan.capabilities.supports_live_option_update);

    // 2. 注册工作空间并跑通一轮 PlainChat，建立 WarmSessionPool 热会话
    let ws = state
        .svc_register_workspace("v3-e2e-ws", &ws_dir.display().to_string())
        .unwrap();
    let flow = state
        .svc_start_plain_chat(&ws.id, Some("stub"), Some("stub/v1"), None)
        .await
        .unwrap();
    let _reply = state
        .svc_chat_orchestrator_opts(
            &ws.id,
            &flow.flow_id,
            "预热测试会话",
            Some("stub"),
            Some("stub/v1"),
            None,
        )
        .await
        .unwrap();

    // 3. 经 HostHub::call_host("local", "update_flow_runtime_options") 热切权限/Plan/思考等级，
    //    验证热会话即时 AppliedLive、FlowDetail/FlowOverview 持久化，以及显式 null 清空权限模式
    let opt_set = hub
        .call_host(
            "local",
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "runtime_id": "stub",
                "permission_mode": "acceptEdits",
                "interaction_mode": "plan",
                "reasoning_effort": "high"
            }),
        )
        .await
        .expect("热会话切换选项应成功");
    assert_eq!(opt_set["permission_mode"], "acceptEdits");
    assert_eq!(opt_set["interaction_mode"], "plan");
    assert_eq!(opt_set["reasoning_effort"], "high");
    assert_eq!(opt_set["outcome"], "applied_live");

    let detail = state
        .svc_get_flow_detail(&ws.id, &flow.flow_id)
        .await
        .unwrap();
    assert_eq!(detail.flow.permission_mode.as_deref(), Some("acceptEdits"));
    assert_eq!(detail.flow.interaction_mode, "plan");
    assert_eq!(detail.flow.reasoning_effort.as_deref(), Some("high"));

    let overview = state
        .svc_list_all_flows_overview()
        .await
        .unwrap()
        .into_iter()
        .find(|o| o.flow.flow_id == flow.flow_id)
        .expect("概览列表应包含新建会话");
    assert_eq!(
        overview.flow.permission_mode.as_deref(),
        Some("acceptEdits")
    );
    assert_eq!(overview.flow.interaction_mode, "plan");
    assert_eq!(overview.flow.reasoning_effort.as_deref(), Some("high"));

    // 显式传 null 清空 permission_mode，同时省略 reasoning_effort 保持原值
    let opt_clear = hub
        .call_host(
            "local",
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "runtime_id": "stub",
                "permission_mode": null
            }),
        )
        .await
        .expect("显式 null 清空权限模式应成功");
    assert!(opt_clear["permission_mode"].is_null());
    assert_eq!(opt_clear["interaction_mode"], "plan");
    assert_eq!(opt_clear["reasoning_effort"], "high");

    // 4. 实时审批端到端：双兄弟待审卡经 respond_runtime_permission(allow_session) 批放行 + 零污染降级 + deny 带反馈
    let (_, orch) = state.get_workspace_services(&ws.id).await.unwrap();
    let gw = Arc::clone(orch.permission_gateway());

    let spawn_perm = |req_id: &'static str, sub_id: Option<&'static str>| {
        let gw_c = Arc::clone(&gw);
        let fid = flow.flow_id.clone();
        let root = ws_dir.clone();
        let (tx, rx) = tokio::sync::oneshot::channel::<String>();
        let tx_cell = Arc::new(std::sync::Mutex::new(Some(tx)));
        let task = tokio::spawn(async move {
            let ev = PermissionRequestEvent {
                request_id: req_id.into(),
                turn_id: "turn-e2e".into(),
                subagent_id: sub_id.map(ToString::to_string),
                tool_name: "Bash".into(),
                tool_kind: "shell".into(),
                title: "执行构建检查".into(),
                arguments_json: r#"{"command":"cargo check"}"#.into(),
                target_paths: Vec::new(),
                command: Some("cargo check".into()),
                plan_markdown: None,
                native_options_json: "[]".into(),
            };
            let req = GatewayPermissionRequest::from_native_event(
                fid,
                "_orchestrator",
                GatewaySessionKind::PlainChat,
                1,
                false,
                root,
                None,
                Some(1),
                sub_id.map(|_| "E2E 子代理".to_string()),
                &ev,
            );
            let on_opened = move |s: &PendingPermissionSummary| {
                if let Some(t) = tx_cell.lock().unwrap().take() {
                    let _ = t.send(s.approval_id.clone());
                }
            };
            gw_c.evaluate_and_wait_with_notifier(req, Some(&on_opened))
                .await
        });
        (rx, task)
    };

    let (apr1_rx, task1) = spawn_perm("req-e2e-1", Some("sub-e2e-1"));
    let (apr2_rx, task2) = spawn_perm("req-e2e-2", None);
    let apr1_id = apr1_rx.await.unwrap();
    let apr2_id = apr2_rx.await.unwrap();

    let resolved = hub
        .call_host(
            "local",
            "respond_runtime_permission",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "approval_id": apr1_id,
                "decision": "allow_session"
            }),
        )
        .await
        .expect("allow_session 审批裁决应成功");
    assert_eq!(resolved["primary_approval_id"], apr1_id);
    assert_eq!(resolved["outbound_decision"], "allow_once");
    let siblings = resolved["auto_approved_siblings"].as_array().unwrap();
    assert!(
        siblings.iter().any(|s| s == &apr2_id),
        "兄弟待审卡应自动批放行，实际: {siblings:?}"
    );

    assert!(matches!(
        task1.await.unwrap(),
        PermissionGatewayOutcome::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            ..
        }
    ));
    assert!(matches!(
        task2.await.unwrap(),
        PermissionGatewayOutcome::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            ..
        }
    ));

    // 再发一条不同命令触发人工审批并以 deny + feedback 拒绝
    let gw_deny = Arc::clone(&gw);
    let fid_deny = flow.flow_id.clone();
    let root_deny = ws_dir.clone();
    let (deny_tx, deny_rx) = tokio::sync::oneshot::channel::<String>();
    let deny_tx_cell = Arc::new(std::sync::Mutex::new(Some(deny_tx)));
    let deny_task = tokio::spawn(async move {
        let ev = PermissionRequestEvent {
            request_id: "req-e2e-deny".into(),
            turn_id: "turn-e2e".into(),
            subagent_id: None,
            tool_name: "Bash".into(),
            tool_kind: "shell".into(),
            title: "执行发布脚本".into(),
            arguments_json: r#"{"command":"npm publish"}"#.into(),
            target_paths: Vec::new(),
            command: Some("npm publish".into()),
            plan_markdown: None,
            native_options_json: "[]".into(),
        };
        let req = GatewayPermissionRequest::from_native_event(
            fid_deny,
            "_orchestrator",
            GatewaySessionKind::PlainChat,
            1,
            false,
            root_deny,
            None,
            Some(1),
            None,
            &ev,
        );
        let on_opened = move |s: &PendingPermissionSummary| {
            if let Some(t) = deny_tx_cell.lock().unwrap().take() {
                let _ = t.send(s.approval_id.clone());
            }
        };
        gw_deny
            .evaluate_and_wait_with_notifier(req, Some(&on_opened))
            .await
    });
    let deny_apr_id = deny_rx.await.unwrap();
    let deny_res = hub
        .call_host(
            "local",
            "respond_runtime_permission",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "approval_id": deny_apr_id,
                "decision": "deny",
                "feedback": "请改用只读检查命令"
            }),
        )
        .await
        .expect("deny 带反馈应成功");
    assert_eq!(deny_res["outbound_decision"], "deny");
    match deny_task.await.unwrap() {
        PermissionGatewayOutcome::Deny { feedback, .. } => {
            assert_eq!(feedback.as_deref(), Some("请改用只读检查命令"));
        }
        other => panic!("预期 Deny 带反馈，实际: {other:?}"),
    }

    // 5. Subagent 列表、独立子通道查询、单点停止与 force=true 双段式强停
    let mut sub_active = SubagentRunRecord::new_running(
        "sub-e2e-1",
        &flow.flow_id,
        "turn-e2e",
        "stub",
        "接口审查子代理",
    );
    sub_active.tool_calls_count = 3;
    state.store.upsert_subagent_run(&sub_active).unwrap();

    let mut sub_parked = SubagentRunRecord::new_running(
        "sub-e2e-parked",
        &flow.flow_id,
        "turn-e2e",
        "stub",
        "常驻监听子代理",
    );
    sub_parked.status = "parked".into();
    state.store.upsert_subagent_run(&sub_parked).unwrap();

    state
        .store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: &flow.flow_id,
            channel: "subagent:sub-e2e-1",
            node_key: Some("_orchestrator"),
            attempt: 1,
            role: "assistant",
            runtime_id: Some("stub"),
            model_id: Some("stub/v1"),
            content: "子代理已完成接口多面核查",
            metadata: serde_json::json!({}),
        })
        .unwrap();

    let sub_runs = hub
        .call_host(
            "local",
            "list_subagent_runs",
            serde_json::json!({ "flow_id": flow.flow_id }),
        )
        .await
        .unwrap();
    assert_eq!(sub_runs.as_array().unwrap().len(), 2);

    let sub_transcript = hub
        .call_host(
            "local",
            "get_subagent_transcript",
            serde_json::json!({ "flow_id": flow.flow_id, "subagent_id": "sub-e2e-1" }),
        )
        .await
        .unwrap();
    let sub_items = sub_transcript.as_array().unwrap();
    assert_eq!(sub_items.len(), 1);
    assert_eq!(sub_items[0]["content"], "子代理已完成接口多面核查");

    // 确认主对话通道未被子代理内容污染
    let main_items = state
        .svc_list_transcripts(&flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        !main_items
            .iter()
            .any(|it| it.content.contains("子代理已完成接口多面核查")),
        "子代理明细不得污染主通道"
    );

    hub.call_host(
        "local",
        "stop_subagent",
        serde_json::json!({ "flow_id": flow.flow_id, "subagent_id": "sub-e2e-1" }),
    )
    .await
    .unwrap();

    let mut sub_force = SubagentRunRecord::new_running(
        "sub-e2e-force",
        &flow.flow_id,
        "turn-e2e-2",
        "stub",
        "强停目标子代理",
    );
    sub_force.status = "running".into();
    state.store.upsert_subagent_run(&sub_force).unwrap();

    let force_res = hub
        .call_host(
            "local",
            "interrupt_orchestrator",
            serde_json::json!({
                "workspace_id": ws.id,
                "flow_id": flow.flow_id,
                "force": true
            }),
        )
        .await
        .unwrap();
    assert!(force_res.is_array());

    let final_runs = state.svc_list_subagent_runs(&flow.flow_id).await.unwrap();
    assert_eq!(
        final_runs
            .iter()
            .find(|r| r.subagent_id == "sub-e2e-1")
            .unwrap()
            .status,
        "stopped"
    );
    assert_eq!(
        final_runs
            .iter()
            .find(|r| r.subagent_id == "sub-e2e-force")
            .unwrap()
            .status,
        "stopped"
    );
    assert_eq!(
        final_runs
            .iter()
            .find(|r| r.subagent_id == "sub-e2e-parked")
            .unwrap()
            .status,
        "parked"
    );

    // 6. 远端主机离线隔离红线：绝不静默回退至 local
    let offline_err = hub
        .call_host(
            "ssh:offline-v3-node",
            "update_flow_runtime_options",
            serde_json::json!({ "flow_id": flow.flow_id, "interaction_mode": "default" }),
        )
        .await
        .unwrap_err();
    assert!(
        offline_err.contains("HOST_OFFLINE")
            || offline_err.contains("未连接")
            || offline_err.contains("不存在"),
        "离线远端调用必须报错且绝不回退 local: {offline_err}"
    );

    hub.shutdown().await;
}

#[tokio::test]
async fn runtime_v3_phase2_extra_options_preferences_and_commands_updated_parity() {
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use zeroflow_desktop::state::HostHub;
    use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage};
    use zf_workbench::server::serve_io;

    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("repo");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let state = Arc::new(DesktopAppState::boot(app_data, repo_root()).await.unwrap());
    let ws = state
        .svc_register_workspace("phase2-e2e", &ws_dir.display().to_string())
        .unwrap();
    let flow = state
        .svc_start_plain_chat(&ws.id, None, None, None)
        .await
        .unwrap();
    let hub = HostHub::new(Arc::clone(&state));

    // 1. 本地 HostHub 写入 extra_options 并同步落库 model_option_preferences
    let updated = hub
        .call_host(
            "local",
            "update_flow_runtime_options",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "runtime_id": "codex",
                "model_id": "gpt-5.4",
                "reasoning_effort": "high",
                "extra_options": [{ "id": "service_tier", "value": "fast" }]
            }),
        )
        .await
        .expect("本地 update_flow_runtime_options 应支持 extra_options");
    assert_eq!(updated["extra_options"]["service_tier"], "fast");

    let prefs = hub
        .call_host(
            "local",
            "list_model_option_preferences",
            serde_json::json!({ "runtime_id": "codex" }),
        )
        .await
        .expect("本地 list_model_option_preferences 应成功");
    let prefs_arr = prefs.as_array().unwrap();
    assert_eq!(prefs_arr.len(), 1);
    assert_eq!(prefs_arr[0]["canonical_model_id"], "gpt-5.4");
    assert_eq!(prefs_arr[0]["extra_options"]["service_tier"], "fast");

    // 2. 远端 SSH/WSL stdio JSON-RPC 往返验证读写与 zeroflow://commands-updated 事件透传
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let (client_read, mut client_write) = tokio::io::split(client_io);

    let srv_backend = Arc::clone(&state);
    let srv_task = tokio::spawn(async move {
        serve_io(srv_backend, server_read, server_write)
            .await
            .unwrap();
    });

    let mut reader = BufReader::new(client_read);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(matches!(
        decode_wire_frame(&line).unwrap().unwrap(),
        WireMessage::Ready { .. }
    ));

    // 通过远端线协议广播 zeroflow://commands-updated 并验证 aliases 与 insert_only 完整透传
    state.emit_event(
        "zeroflow://commands-updated",
        serde_json::json!({
            "flow_id": flow.flow_id,
            "workspace_id": ws.id,
            "runtime_id": "codex",
            "commands": [{
                "name": "review",
                "description": "审查",
                "argument_hint": null,
                "kind": "command",
                "source": "native",
                "aliases": ["rv"],
                "insert_only": true
            }]
        }),
    );

    line.clear();
    reader.read_line(&mut line).await.unwrap();
    match decode_wire_frame(&line).unwrap().unwrap() {
        WireMessage::Event { event, payload } => {
            assert_eq!(event, "zeroflow://commands-updated");
            assert_eq!(payload["flow_id"], flow.flow_id);
            assert_eq!(payload["workspace_id"], ws.id);
            assert_eq!(payload["runtime_id"], "codex");
            assert_eq!(payload["commands"][0]["aliases"][0], "rv");
            assert_eq!(payload["commands"][0]["insert_only"], true);
        }
        other => panic!("预期远端透传 zeroflow://commands-updated，实际: {other:?}"),
    }

    // 通过远端线协议调用 list_model_option_preferences 与 update_flow_runtime_options
    let req_prefs = encode_wire_frame(&WireMessage::Request {
        id: 101,
        method: "list_model_option_preferences".into(),
        params: serde_json::json!({ "runtime_id": "codex" }),
    })
    .unwrap();
    client_write.write_all(&req_prefs).await.unwrap();
    client_write.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    match decode_wire_frame(&line).unwrap().unwrap() {
        WireMessage::Response {
            id: 101,
            ok: true,
            result: Some(val),
            ..
        } => {
            assert_eq!(val.as_array().unwrap().len(), 1);
            assert_eq!(val[0]["extra_options"]["service_tier"], "fast");
        }
        other => panic!("预期远端 list_model_option_preferences 成功返回，实际: {other:?}"),
    }

    // 通过远端线协议调用 update_flow_runtime_options 修改 reasoning_effort 与 extra_options，并回读校验偏好已更新
    let req_update = encode_wire_frame(&WireMessage::Request {
        id: 102,
        method: "update_flow_runtime_options".into(),
        params: serde_json::json!({
            "flow_id": flow.flow_id,
            "runtime_id": "codex",
            "model_id": "gpt-5.4",
            "reasoning_effort": "low",
            "extra_options": [
                { "id": "service_tier", "value": "standard" },
                { "id": "verbosity", "value": "concise" }
            ]
        }),
    })
    .unwrap();
    client_write.write_all(&req_update).await.unwrap();
    client_write.flush().await.unwrap();
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Event { .. } => continue,
            WireMessage::Response {
                id: 102,
                ok: true,
                result: Some(val),
                ..
            } => {
                assert_eq!(val["reasoning_effort"], "low");
                assert_eq!(val["extra_options"]["service_tier"], "standard");
                assert_eq!(val["extra_options"]["verbosity"], "concise");
                break;
            }
            other => panic!("预期远端 update_flow_runtime_options 成功返回，实际: {other:?}"),
        }
    }

    let req_prefs_after = encode_wire_frame(&WireMessage::Request {
        id: 103,
        method: "list_model_option_preferences".into(),
        params: serde_json::json!({ "runtime_id": "codex" }),
    })
    .unwrap();
    client_write.write_all(&req_prefs_after).await.unwrap();
    client_write.flush().await.unwrap();
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Event { .. } => continue,
            WireMessage::Response {
                id: 103,
                ok: true,
                result: Some(val),
                ..
            } => {
                let arr = val.as_array().unwrap();
                assert_eq!(arr.len(), 1);
                assert_eq!(arr[0]["canonical_model_id"], "gpt-5.4");
                assert_eq!(arr[0]["reasoning_effort"], "low");
                assert_eq!(arr[0]["extra_options"]["service_tier"], "standard");
                assert_eq!(arr[0]["extra_options"]["verbosity"], "concise");
                break;
            }
            other => panic!("预期远端 list_model_option_preferences 返回更新后偏好，实际: {other:?}"),
        }
    }

    let req_shutdown = encode_wire_frame(&WireMessage::Request {
        id: 104,
        method: "shutdown".into(),
        params: serde_json::json!({}),
    })
    .unwrap();
    client_write.write_all(&req_shutdown).await.unwrap();
    client_write.flush().await.unwrap();
    srv_task.await.unwrap();
    hub.shutdown().await;
}

#[tokio::test]
async fn phase3a_native_v3_rpcs_local_and_remote_e2e() {
    use std::sync::Arc;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use zeroflow_desktop::state::HostHub;
    use zf_store::{NewTranscriptItem, TurnDiffRecord};
    use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage};
    use zf_workbench::server::serve_io;

    let dir = tempfile::tempdir().unwrap();
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("ws_p3a");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let state = Arc::new(
        DesktopAppState::boot_with_extra_plugins(
            app_data,
            repo_root(),
            &[("zf.test.stub", &stub_runtime::PLUGIN)],
        )
        .await
        .unwrap(),
    );
    let hub = HostHub::new(Arc::clone(&state));
    let ws = state
        .svc_register_workspace("三期A端到端仓", &ws_dir.display().to_string())
        .unwrap();

    // 使用 stub 启动一个 PlainChat 会话并发送一轮消息，建立原生 session 绑定
    let flow = state
        .svc_start_plain_chat(&ws.id, Some("stub"), Some("stub/v1"), None)
        .await
        .unwrap();
    let reply = state
        .svc_chat_orchestrator_with_attachments(
            &ws.id,
            &flow.flow_id,
            "验证三期 A RPC 端到端 [SIM:ECHO]",
            &[],
            Some("stub"),
            Some("stub/v1"),
            None,
        )
        .await
        .unwrap();
    assert!(reply.content.contains("StubRuntime"));

    // 预置一条 turn_diff 记录用于验证 get_session_turn_diffs 端到端返回
    state
        .store
        .upsert_turn_diff(&TurnDiffRecord {
            flow_id: flow.flow_id.clone(),
            scope_key: "_orchestrator".into(),
            turn_id: "stub-turn-1".into(),
            runtime_id: "stub".into(),
            unified_diff: Some("diff --git a/README.md b/README.md\n+phase3a".into()),
            files_json: serde_json::json!([{
                "path": "README.md",
                "old_path": null,
                "status": "modified",
                "unified_diff": "+phase3a",
                "additions": 1,
                "deletions": 0
            }])
            .to_string(),
            is_cumulative: false,
            updated_at: chrono::Utc::now().to_rfc3339(),
        })
        .unwrap();

    // 1. 本地 HostHub RPC：get_flow_runtime_v3_state 应返回 stub 活跃会话状态
    let v3_state = hub
        .call_host(
            "local",
            "get_flow_runtime_v3_state",
            serde_json::json!({ "flow_id": flow.flow_id }),
        )
        .await
        .expect("本地 get_flow_runtime_v3_state 应成功");
    assert_eq!(v3_state["flow_id"], flow.flow_id);
    assert_eq!(v3_state["active_runtime_id"], "stub");
    assert_eq!(v3_state["has_native_session"], true);

    // 2. 本地 HostHub RPC：get_session_turn_diffs 应返回解析后的文件 diff 列表
    let diffs = hub
        .call_host(
            "local",
            "get_session_turn_diffs",
            serde_json::json!({ "flow_id": flow.flow_id }),
        )
        .await
        .expect("本地 get_session_turn_diffs 应成功");
    let diffs_arr = diffs.as_array().unwrap();
    assert_eq!(diffs_arr.len(), 1);
    assert_eq!(diffs_arr[0]["turn_id"], "stub-turn-1");
    assert_eq!(diffs_arr[0]["files"][0]["path"], "README.md");
    assert_eq!(diffs_arr[0]["files"][0]["additions"], 1);

    // 3. 本地 HostHub RPC：rewind_orchestrator_turn_v3 在 stub(rewind=none) 上必须诚实拒绝且零删除记录
    let msgs_before = state
        .svc_list_transcripts(&flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(msgs_before.len(), 2);
    let rewind_err = hub
        .call_host(
            "local",
            "rewind_orchestrator_turn_v3",
            serde_json::json!({
                "flow_id": flow.flow_id,
                "target_transcript_id": msgs_before[0].id,
                "revert_files": false,
                "action": "apply"
            }),
        )
        .await
        .expect_err("rewind=none 时 rewind_orchestrator_turn_v3 必须被 RPC 层诚实拒绝");
    assert!(
        rewind_err.contains("rewind=none") || rewind_err.contains("不支持原生会话回退"),
        "unexpected rewind_err: {rewind_err}"
    );
    let msgs_after = state
        .svc_list_transcripts(&flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(msgs_after.len(), 2, "回退被拒后本地 transcript 必须毫发无损");

    // 4. 其余能力门控 RPC（compact / auto_compaction / side_question / followup / queue）在 stub 不支持时均应诚实拒绝
    for (method, params) in [
        (
            "compact_orchestrator_session",
            serde_json::json!({ "flow_id": flow.flow_id, "instructions": null }),
        ),
        (
            "set_orchestrator_auto_compaction",
            serde_json::json!({ "flow_id": flow.flow_id, "enabled": true }),
        ),
        (
            "ask_side_question",
            serde_json::json!({ "flow_id": flow.flow_id, "question": "简述当前进展", "history": [] }),
        ),
        (
            "enqueue_native_followup",
            serde_json::json!({ "flow_id": flow.flow_id, "message": "继续检查", "attachments": [] }),
        ),
        (
            "configure_native_queue",
            serde_json::json!({ "flow_id": flow.flow_id, "steering_mode": "one-at-a-time", "followup_mode": "all", "clear": false }),
        ),
    ] {
        let err = hub
            .call_host("local", method, params)
            .await
            .expect_err(&format!("stub 不支持 `{method}` 时必须诚实报错"));
        assert!(
            err.contains("不支持"),
            "`{method}` 应返回能力不支持错误，实际: {err}"
        );
    }

    // 5. 远端 stdio 线协议验证 get_flow_runtime_v3_state / get_session_turn_diffs / rewind_orchestrator_turn_v3 往返一致
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (server_read, server_write) = tokio::io::split(server_io);
    let (client_read, mut client_write) = tokio::io::split(client_io);

    let srv_backend = Arc::clone(&state);
    let srv_task = tokio::spawn(async move {
        serve_io(srv_backend, server_read, server_write)
            .await
            .unwrap();
    });

    let mut reader = BufReader::new(client_read);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert!(matches!(
        decode_wire_frame(&line).unwrap().unwrap(),
        WireMessage::Ready { .. }
    ));

    // 远端调用 rewind_orchestrator_turn_v3（应返回 ok=false 且保留错误原因）
    let req_rewind = encode_wire_frame(&WireMessage::Request {
        id: 301,
        method: "rewind_orchestrator_turn_v3".into(),
        params: serde_json::json!({
            "flow_id": flow.flow_id,
            "target_transcript_id": msgs_before[0].id,
            "revert_files": false,
            "action": "apply"
        }),
    })
    .unwrap();
    client_write.write_all(&req_rewind).await.unwrap();
    client_write.flush().await.unwrap();
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Event { .. } => continue,
            WireMessage::Response {
                id: 301,
                ok: false,
                error: Some(err),
                ..
            } => {
                assert!(
                    err.contains("rewind=none") || err.contains("不支持原生会话回退"),
                    "远端应诚实返回 rewind 拒绝错误，实际: {err}"
                );
                break;
            }
            other => panic!("预期远端 rewind_orchestrator_turn_v3 拒绝，实际: {other:?}"),
        }
    }

    // 远端调用 get_flow_runtime_v3_state 验证成功返回
    let req_state = encode_wire_frame(&WireMessage::Request {
        id: 302,
        method: "get_flow_runtime_v3_state".into(),
        params: serde_json::json!({ "flow_id": flow.flow_id }),
    })
    .unwrap();
    client_write.write_all(&req_state).await.unwrap();
    client_write.flush().await.unwrap();
    loop {
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        match decode_wire_frame(&line).unwrap().unwrap() {
            WireMessage::Event { .. } => continue,
            WireMessage::Response {
                id: 302,
                ok: true,
                result: Some(val),
                ..
            } => {
                assert_eq!(val["active_runtime_id"], "stub");
                assert_eq!(val["has_native_session"], true);
                break;
            }
            other => panic!("预期远端 get_flow_runtime_v3_state 成功，实际: {other:?}"),
        }
    }

    let _extra = state.store.append_transcript_item(&NewTranscriptItem {
        flow_id: &flow.flow_id,
        channel: "orchestrator",
        node_key: Some("_orchestrator"),
        attempt: 1,
        role: "system",
        runtime_id: Some("stub"),
        model_id: None,
        content: "收尾检查",
        metadata: serde_json::json!({}),
    });

    let req_shutdown = encode_wire_frame(&WireMessage::Request {
        id: 303,
        method: "shutdown".into(),
        params: serde_json::json!({}),
    })
    .unwrap();
    client_write.write_all(&req_shutdown).await.unwrap();
    client_write.flush().await.unwrap();
    srv_task.await.unwrap();
    hub.shutdown().await;
}

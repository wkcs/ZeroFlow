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
    let orch_msgs = state
        .svc_list_transcripts("flow-ui-001", Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_msgs.len(), 6);
    let deleted = state
        .svc_revert_orchestrator_turn(&ws.id, "flow-ui-001", orch_msgs[0].id)
        .await
        .unwrap();
    assert_eq!(deleted, 6);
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

    // 5. 从 AI 回复节点真实分支出独立工作流：复制对话历史与附件文件，原流不受影响
    let forked = state
        .svc_fork_orchestrator_turn(&ws.id, &flow.flow_id, reply.id)
        .await
        .unwrap();
    assert_ne!(forked.flow_id, flow.flow_id);
    assert!(forked.inputs_json.contains("(分支)"));
    let forked_msgs = state
        .svc_list_transcripts(&forked.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(forked_msgs.len(), 2);
    assert_eq!(forked_msgs[0].content, "分析下这个文件和截图 [SIM:ECHO]");
    let forked_img = state
        .svc_get_chat_attachment(&ws.id, &forked.flow_id, img_rel)
        .await
        .unwrap();
    assert_eq!(forked_img.content, png_b64);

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
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: zf_contracts::zeroflow_runtime::types::HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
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
    })
    .unwrap();
    assert!(prep
        .request
        .mcp_servers
        .iter()
        .any(|m| m.id == "sec-suite__sec-mcp" && !m.priority));
    assert!(!prep
        .request
        .mcp_servers
        .iter()
        .any(|m| m.id == "sec-suite:sec-mcp"));
    assert!(prep
        .request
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

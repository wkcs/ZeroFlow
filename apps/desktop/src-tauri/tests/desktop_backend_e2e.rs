use std::collections::BTreeMap;
use std::path::PathBuf;

use zf_contracts::agent::{AgentHookConfig, AgentHookKind, ToolsPolicy};
use zf_contracts::model::ApprovalVerdict;
use zeroflow_desktop::commands::{
    AgentProfileInput, MarketPublishParams, RuntimeConfigInput, SharedMcpInput,
    WorkspaceConfigInput,
};
use zeroflow_desktop::state::DesktopAppState;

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
    let app_data = dir.path().join("app_data");
    let ws_dir = dir.path().join("my_project");
    std::fs::create_dir_all(&ws_dir).unwrap();

    let state = DesktopAppState::boot(app_data, repo_root()).await.unwrap();

    // 1. 内置市场已自动发布两个预定义工作流：feature-delivery 与 hotfix-triage
    let catalog = state.svc_market_search("").unwrap();
    assert!(catalog.iter().any(|c| c.id == "feature-delivery"));
    assert!(catalog.iter().any(|c| c.id == "hotfix-triage"));

    // 校验 Core 仅内置 2 个基础 Agents（orchestrator / worker）与 2 个极简核心 Skills（zf-core / zf-orchestrator），
    // 且官方插件包持久化安装在 workflows/<id>/<version>/（含配套 agents/skills/templates）
    let seeded_agents = state.svc_list_agents().unwrap();
    let builtin_agent_ids: Vec<String> = seeded_agents
        .iter()
        .filter(|a| a.source == "builtin")
        .map(|a| a.id.clone())
        .collect();
    assert_eq!(builtin_agent_ids.len(), 2);
    assert!(builtin_agent_ids.iter().any(|id| id == "orchestrator"));
    assert!(builtin_agent_ids.iter().any(|id| id == "worker"));

    let seeded_skills = state.svc_list_shared_skills().unwrap();
    let builtin_skill_ids: Vec<String> = seeded_skills
        .iter()
        .filter(|s| s.source == "builtin")
        .map(|s| s.id.clone())
        .collect();
    assert_eq!(builtin_skill_ids.len(), 2);
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-core"));
    assert!(builtin_skill_ids.iter().any(|id| id == "zf-orchestrator"));

    // 官方工作流插件持久化安装目录保留完整领域资产（不删除）
    let fd_installed = state.workflows_dir().join("feature-delivery").join("3.0.0");
    assert!(fd_installed.join("agents/developer.md").is_file());
    assert!(fd_installed.join("skills/sp-brainstorming/SKILL.md").is_file());
    assert!(fd_installed.join("templates/prd.md").is_file());

    // 2. 探测运行时：ZeroAgent (zero) 已被移除，仅保留 4 个真实运行时适配器
    let rts = state.svc_probe_runtimes().await.unwrap();
    assert_eq!(rts.len(), 4);
    assert!(!rts.iter().any(|r| r.id == "zero"));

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
  runtime: zero
  model: zero/deterministic-v1
shared:
  runtime: zero
  model: zero/deterministic-v1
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
        )
        .await
        .unwrap();
    assert_eq!(flow.flow_id, "flow-ui-001");
    assert_eq!(flow.status, "pending");
    assert_eq!(
        state.store.get_node("flow-ui-001", "start").unwrap().status,
        "pending"
    );

    // 5. 编排对话（首次发消息后才激活工作流与开始节点）
    let chat = state
        .svc_chat_orchestrator(&ws.id, "flow-ui-001", "请汇报当前状态")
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

    // 6. 使用 zero runtime 通过本地 IPC 登记 PRD 并自动触发 Gerrit Review 门禁
    let draft = dir.path().join("ui_prd.md");
    std::fs::write(&draft, "# PRD\n## 1. 背景\n通过桌面端触发执行\n").unwrap();
    let prompt = format!("[SIM:REGISTER:prd:{}]", draft.display());
    state
        .svc_execute_node_with_runtime(&ws.id, "flow-ui-001", "clarify", &prompt, Some("zero"))
        .await
        .unwrap();

    let detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(detail.flow.status, "waiting_approval");
    assert_eq!(detail.artifacts.len(), 1);
    assert!(detail.readme_md.contains("快速校验流"));

    // 7. 审批中心通过 Gerrit Review -> 工作流完成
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
            },
        )
        .await
        .unwrap();

    let final_detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(final_detail.nodes.iter().find(|n| n.node_key == "clarify").unwrap().status, "completed");
    assert_eq!(final_detail.nodes.iter().find(|n| n.node_key == "end").unwrap().status, "ready");
    assert!(!final_detail.edges.is_empty());

    let (eng, _) = state.get_workspace_services(&ws.id).await.unwrap();
    eng.complete_node("flow-ui-001", "end").unwrap();
    let completed_detail = state.svc_get_flow_detail(&ws.id, "flow-ui-001").await.unwrap();
    assert_eq!(completed_detail.flow.status, "completed");

    // 7a. 校验编排会话退回与停止能力
    let orch_msgs = state
        .svc_list_transcripts("flow-ui-001", Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_msgs.len(), 2);
    let deleted = state
        .svc_revert_orchestrator_turn(&ws.id, "flow-ui-001", orch_msgs[0].id)
        .await
        .unwrap();
    assert_eq!(deleted, 2);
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

    // 8. 插件列表与运行时扫描分离（不暴露 zf.runtime.zero 且过滤本机不支持的运行时）
    let plugins = state.svc_list_plugins();
    assert!(plugins.iter().any(|p| p.name == "zf.runtime.claude"));
    assert!(plugins.iter().any(|p| p.name == "zf.runtime.codex"));
    assert!(plugins.iter().any(|p| p.name == "zf.hook.builtin"));
    assert!(!plugins.iter().any(|p| p.name == "zf.runtime.zero"));

    let scanned = state.svc_scan_local_runtimes().await.unwrap();
    assert!(!scanned.iter().any(|r| r.runtime_id == "zero"));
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
            default_runtime: "codex".into(),
            default_model: Some("gpt-6.2-sol".into()),
            default_reasoning_effort: Some("medium".into()),
            max_concurrency: 4,
            skills: vec!["rust-strict".into()],
            mcps: vec!["docs-mcp".into()],
            hooks: vec!["ws-lint".into()],
            cli_tools: vec!["cargo".into()],
            env: BTreeMap::from([("WS_FLAG".into(), "1".into())]),
        })
        .unwrap();
    assert_eq!(updated_ws.default_runtime, "codex");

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
    assert!(saved_agent.mcps.contains(&"zeroflow-core".to_string()));

    let merged = state
        .svc_preview_merged_agent_config(&ws.id, "custom-dev")
        .unwrap();
    assert_eq!(merged.runtime, "codex");
    assert_eq!(merged.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(merged.reasoning_effort.as_deref(), Some("xhigh"));
    assert!(merged.skills.contains(&"rust-strict".to_string()));
    assert!(merged.skills.contains(&"zf-core".to_string()));
    assert!(merged.mcp.contains(&"docs-mcp".to_string()));
    assert!(merged.mcp.contains(&"zeroflow-core".to_string()));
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
    assert!(!scanned.iter().any(|r| r.runtime_id == "zero"));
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
            if rt.runtime_id != "zero" {
                assert!(
                    s.binary_path.is_some(),
                    "ready runtime {} must record discovered scan.binary_path",
                    rt.runtime_id
                );
            }
        }
        if matches!(rt.runtime_id.as_str(), "cursor" | "opencode") && rt.status == "offline" {
            assert!(
                scan.map(|s| s.models.is_empty()).unwrap_or(true),
                "offline runtime {} must not fabricate models",
                rt.runtime_id
            );
        }
    }

    state.shutdown().await;
}

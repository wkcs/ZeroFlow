use std::path::PathBuf;

use zf_contracts::model::ApprovalVerdict;
use zeroflow_desktop::commands::MarketPublishParams;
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

    // 1. 内置市场已自动发布 feature-delivery
    let catalog = state.svc_market_search("").unwrap();
    assert!(catalog.iter().any(|c| c.id == "feature-delivery"));

    // 2. 探测 5 个 Runtime
    let rts = state.svc_probe_runtimes().await.unwrap();
    assert_eq!(rts.len(), 5);
    assert!(rts.iter().find(|r| r.id == "zero").unwrap().authenticated);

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

    // 5. 编排对话
    let chat = state
        .svc_chat_orchestrator(&ws.id, "flow-ui-001", "请汇报当前状态")
        .await
        .unwrap();
    assert!(chat.content.contains("clarify"));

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
    assert_eq!(final_detail.flow.status, "completed");

    state.shutdown().await;
}

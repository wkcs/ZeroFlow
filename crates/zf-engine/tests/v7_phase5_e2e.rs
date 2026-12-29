//! v7.0 Phase 5 端到端测试：
//! 验证非研发示范流 `official-plugins/research-synthesis` 在零 `.git` 目录、零 Core 改动下
//! 完整跑通 `Data` 交付件 L1 Schema 校验 -> 下游消费 -> 血缘采集 -> `stale` 脏标记传播；
//! 以及 `official-plugins/superpowers` v7.0 重塑拓扑与能力锁完整性。

use std::fs;
use std::path::PathBuf;

use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::model::ArtifactType;
use zf_engine::{RegisterArtifactParams, WorkflowEngine};
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn set_status(engine: &WorkflowEngine, flow_id: &str, node_key: &str, status: &str) {
    let mut node = engine.store().get_node(flow_id, node_key).unwrap();
    node.status = status.to_string();
    engine.store().upsert_node(&node).unwrap();
}

#[test]
fn superpowers_v7_and_research_synthesis_parse_cleanly() {
    let root = repo_root();
    let sp_yaml = fs::read_to_string(root.join("official-plugins/superpowers/workflow.zf.yaml"))
        .unwrap();
    let sp = parse_workflow_yaml(&sp_yaml).unwrap();
    assert_eq!(sp.version, "7.0.0");
    assert!(sp.nodes.iter().any(|n| n.id == "wave-execute"));
    assert!(!sp.nodes.iter().any(|n| n.id == "sdd-execute"));

    let rs_yaml =
        fs::read_to_string(root.join("official-plugins/research-synthesis/workflow.zf.yaml"))
            .unwrap();
    let rs = parse_workflow_yaml(&rs_yaml).unwrap();
    assert_eq!(rs.id, "research-synthesis");
    let gather = rs.nodes.iter().find(|n| n.id == "evidence-gather").unwrap();
    assert_eq!(gather.artifacts[0].artifact_type, ArtifactType::Data);
    assert_eq!(gather.verify.len(), 1);
}

#[test]
fn research_synthesis_runs_without_git_with_data_schema_and_stale_propagation() {
    let root = repo_root();
    let rs_yaml =
        fs::read_to_string(root.join("official-plugins/research-synthesis/workflow.zf.yaml"))
            .unwrap();

    // 纯临时目录（明确不存在 .git）
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws_no_git");
    let tpl = root.join("official-plugins/research-synthesis");
    let truth = tmp.path().join("truth");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&truth).unwrap();
    assert!(!ws.join(".git").exists());

    let store = Store::open_in_memory().unwrap();
    let engine =
        WorkflowEngine::new_with_truth_root("ws-rs", "Research", &ws, &tpl, Some(truth), store)
            .unwrap();
    let flow_id = "flow-rs-1";
    engine
        .start_flow(flow_id, &rs_yaml, serde_json::json!({ "research_topic": "AI 代理可靠性" }))
        .unwrap();

    // 1. scope-clarify 完成
    set_status(&engine, flow_id, "scope-clarify", "running");
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "scope-clarify",
                artifact_name: "research-brief",
                from_path: None,
                from_git: false,
                registered_by: "analyst",
            },
            Some("# 研究范围简报\n\n## 1. 核心研究问题\n评估可靠性指标".into()),
        )
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "scope-clarify", Some("next"), Some("范围明确"))
        .unwrap();

    // 2. evidence-gather 先提交缺字段 JSON -> L1 Schema 门禁应拦截
    set_status(&engine, flow_id, "evidence-gather", "running");
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "evidence-gather",
                artifact_name: "sources-index",
                from_path: None,
                from_git: false,
                registered_by: "analyst",
            },
            Some(r#"{"topic":"AI 代理可靠性"}"#.into()),
        )
        .unwrap();
    let bad_gate = engine
        .run_node_verifiers_preview(flow_id, "evidence-gather")
        .unwrap()
        .expect("应返回验证交付件");
    assert!(!bad_gate.passed, "缺 sources/findings 时 L1 Schema 校验应失败: {bad_gate:?}");

    // 补齐必填字段后 L1 通过并推进下游
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "evidence-gather",
                artifact_name: "sources-index",
                from_path: None,
                from_git: false,
                registered_by: "analyst",
            },
            Some(r#"{"topic":"AI 代理可靠性","sources":[{"id":"S1","url":"https://example.org/p1"}],"findings":[{"claim":"评估需闭环","source_ids":["S1"]}]}"#.into()),
        )
        .unwrap();
    let ok_gate = engine
        .run_node_verifiers_preview(flow_id, "evidence-gather")
        .unwrap()
        .expect("应返回验证交付件");
    assert!(ok_gate.passed, "补齐字段后 L1 Schema 应通过: {ok_gate:?}");
    engine
        .complete_node_with_output(flow_id, "evidence-gather", Some("next"), Some("信源就绪"))
        .unwrap();

    // 3. synthesis-draft 与 fact-audit 完成并采集血缘
    set_status(&engine, flow_id, "synthesis-draft", "running");
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "synthesis-draft",
                artifact_name: "final-report",
                from_path: None,
                from_git: false,
                registered_by: "analyst",
            },
            Some("# 深度研究报告\n\n基于 S1 得出结论。".into()),
        )
        .unwrap();
    let mut draft_node = engine.store().get_node(flow_id, "synthesis-draft").unwrap();
    draft_node.status = "completed".into();
    engine.store().upsert_node(&draft_node).unwrap();

    set_status(&engine, flow_id, "fact-audit", "running");
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "fact-audit",
                artifact_name: "audit-verdict",
                from_path: None,
                from_git: false,
                registered_by: "auditor",
            },
            Some(r#"{"verdict":"pass","checked_sources":["S1"]}"#.into()),
        )
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "fact-audit", Some("next"), Some("核查通过"))
        .unwrap();

    // 4. 修改上游 sources-index 为新版本 -> 下游 final-report 与 audit-verdict 应自动标记 stale
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "evidence-gather",
                artifact_name: "sources-index",
                from_path: None,
                from_git: false,
                registered_by: "analyst",
            },
            Some(r#"{"topic":"AI 代理可靠性","sources":[{"id":"S1","url":"https://example.org/p1"},{"id":"S2","url":"https://example.org/p2"}],"findings":[{"claim":"更新发现","source_ids":["S1","S2"]}]}"#.into()),
        )
        .unwrap();

    let draft_latest = engine
        .store()
        .latest_artifact_version(flow_id, "synthesis-draft.final-report")
        .unwrap()
        .unwrap();
    let audit_latest = engine
        .store()
        .latest_artifact_version(flow_id, "fact-audit.audit-verdict")
        .unwrap()
        .unwrap();
    assert!(draft_latest.stale, "上游信源改版后 final-report 应被标记 stale");
    assert!(audit_latest.stale, "上游信源改版后 audit-verdict 应被标记 stale");
}

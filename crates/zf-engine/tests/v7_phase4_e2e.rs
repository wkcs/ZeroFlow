//! v7.0 Phase 4 端到端测试：
//! 1. 内容寻址黑匣子 Blob 去重 + 零 Token 离线确定性重放（`replay_flow` & `IpcCommand::ReplayFlow`）
//! 2. 4 类自动 `Incident` 采集（Gerrit Blocker / `harness_violation` / `doom_loop_repeated_error` / `context_reset`）+ `.zf-audit/incidents.jsonl`
//! 3. `export_eval_from_incident` / `export_eval_from_artifact` + `run_eval_suite` Before/After 回归对比
//! 4. `fleet_audit` 跨 Flow 统一聚合（首次通过率、平均修订次数、Top Incident、模型/模板分组与过滤）
//! 5. 全靶点真生效 `Evolution Overlay`（`prompt` / `hook_rule` / `memory_playbook`）+ `rollback` 原子恢复 + 自然选择淘汰 + Executor RBAC

use std::fs;

use chrono::{Duration, Utc};
use zf_contracts::hook_rules::{
    apply_evolution_hook_overlays, evaluate_pre_tool, PreToolRuleOptions, PreToolVerdict,
};
use zf_contracts::ipc::{check_rbac, IpcCommand, IpcResponse};
use zf_contracts::model::{
    ApprovalVerdict, CommentSeverity, DevTraceSpan, DiffSide, DraftInlineComment,
    IncidentCategory, IncidentRecord, IncidentSeverity, OverlayStatus, RunRole, RunTokenClaims,
};
use zf_contracts::prompts::{
    render_prompt_with_home, FinishNudgeVm, PromptTemplate, TemplateSource,
};
use zf_engine::observability::{
    export_eval_from_artifact, export_eval_from_incident, fleet_audit, replay_flow, run_eval_suite,
    FleetAuditFilter,
};
use zf_engine::{
    resolve_evolution_home_dir, EngineIpcHandler, RegisterArtifactParams, RsiProposeParams,
    WorkflowEngine,
};
use zf_host::IpcCommandHandler;
use zf_store::Store;

fn make_claims(ws_id: &str, flow_id: &str, role: RunRole, node_key: Option<&str>) -> RunTokenClaims {
    RunTokenClaims {
        token_id: format!("tok-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
        role,
        workspace_id: ws_id.into(),
        flow_id: flow_id.into(),
        node_key: node_key.map(ToString::to_string),
        agent_run_id: Some("run-test-1".into()),
        parent_run_id: None,
        allowed_artifacts: Vec::new(),
        expires_at: Utc::now() + Duration::hours(1),
    }
}

fn setup_engine(tmp: &tempfile::TempDir, ws_id: &str) -> (WorkflowEngine, EngineIpcHandler) {
    let ws = tmp.path().join("ws");
    let tpl = tmp.path().join("tpl");
    let truth = tmp.path().join("truth");
    fs::create_dir_all(&ws).unwrap();
    fs::create_dir_all(&tpl).unwrap();
    fs::create_dir_all(&truth).unwrap();
    let store = Store::open_in_memory().unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        ws_id,
        "Phase4 Test",
        &ws,
        &tpl,
        Some(truth),
        store,
    )
    .unwrap();
    let handler = EngineIpcHandler {
        engine: engine.clone(),
    };
    (engine, handler)
}

fn simple_wf_yaml(wf_id: &str) -> String {
    format!(
        r#"
schema: zeroflow/v1
id: {wf_id}
name: Phase4 测试工作流
version: 1.0.0
orchestration_mode: deterministic
nodes:
  - id: n1
    name: 节点一
    artifacts:
      - name: spec
        type: markdown
        path: spec.md
  - id: n2
    name: 节点二
    depends_on: [n1]
    artifacts:
      - name: report
        type: markdown
        path: report.md
"#
    )
}

fn propose_verify_approve_apply(
    engine: &WorkflowEngine,
    params: RsiProposeParams,
) -> zf_contracts::model::RsiProposalRecord {
    let prop = engine.propose_rsi(params).unwrap();
    let verified = engine.verify_rsi_proposal(&prop.proposal_id).unwrap();
    assert_eq!(verified.status, "verified", "提案应通过验证: {:?}", verified.critic_notes);
    let approved = engine
        .transition_rsi_proposal(&prop.proposal_id, "approve", Some("测试批准"), "human")
        .unwrap();
    assert_eq!(approved.status, "approved");
    let applied = engine
        .transition_rsi_proposal(&prop.proposal_id, "apply", Some("测试应用"), "human")
        .unwrap();
    assert_eq!(applied.status, "applied");
    applied
}

#[tokio::test]
async fn blackbox_blob_dedup_and_replay_flow_integrity() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, handler) = setup_engine(&tmp, "ws-p4-replay");
    let flow_id = "flow-p4-replay";
    engine
        .start_flow(flow_id, &simple_wf_yaml("wf-replay"), serde_json::json!({}))
        .unwrap();

    // 同内容写入两次：哈希一致且对象库仅存 1 份文件
    let h1 = engine.vault().put_blob(b"system prompt payload").unwrap();
    let h2 = engine.vault().put_blob(b"system prompt payload").unwrap();
    assert_eq!(h1, h2);
    assert_eq!(
        engine.vault().get_blob_utf8(&h1).unwrap(),
        "system prompt payload"
    );
    let h_user = engine.vault().put_blob(b"user prompt payload").unwrap();

    let entries: Vec<_> = fs::read_dir(engine.vault().blobs_dir())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(entries.len(), 2, "去重后应仅存在 2 个 Blob 文件");

    let now = Utc::now().to_rfc3339();
    engine
        .record_dev_trace_span(&DevTraceSpan {
            span_id: "sp-p4-1".into(),
            flow_id: flow_id.into(),
            node_key: Some("n1".into()),
            span_kind: "context_manifest_prepared".into(),
            name: "prepare".into(),
            status: "ok".into(),
            prompt_blob_hash: Some(h1.clone()),
            user_prompt_blob_hash: Some(h_user.clone()),
            started_at: now.clone(),
            ended_at: now,
            ..Default::default()
        })
        .unwrap();

    // 直接调用与 IPC 调用均可成功重放
    let report = replay_flow(&engine, flow_id).unwrap();
    assert!(report.passed, "期望重放通过: {:?}", report.divergences);
    assert!(report.verified_blobs >= 2);
    assert!(report.missing_blobs.is_empty());

    let human = make_claims("ws-p4-replay", flow_id, RunRole::Human, None);
    let resp = handler
        .handle(&human, IpcCommand::ReplayFlow { flow_id: None })
        .await;
    match resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["passed"].as_bool(), Some(true));
            assert_eq!(data["verified_blobs"].as_u64(), Some(2));
        }
        other => panic!("期望 ReplayFlow Ok，实际: {other:?}"),
    }

    // 删除一个 Blob 文件后，重放应报告缺失与 passed == false
    fs::remove_file(engine.vault().blobs_dir().join(&h_user)).unwrap();
    let broken = replay_flow(&engine, flow_id).unwrap();
    assert!(!broken.passed);
    assert_eq!(broken.missing_blobs.len(), 1);
    assert_eq!(broken.missing_blobs[0], h_user);
}

#[tokio::test]
async fn auto_incident_collection_covers_four_sources_and_jsonl_mirror() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, handler) = setup_engine(&tmp, "ws-p4-inc");
    let flow_id = "flow-p4-inc";
    engine
        .start_flow(flow_id, &simple_wf_yaml("wf-inc"), serde_json::json!({}))
        .unwrap();

    // 将 n1 置为 running 后发起人工评审，以便 RequestChanges 合法流转至 reworking
    let mut n1_rec = engine.store().get_node(flow_id, "n1").unwrap();
    n1_rec.status = "running".into();
    engine.store().upsert_node(&n1_rec).unwrap();

    // 1) Gerrit Blocker 批注 -> human_correction / review_blocker
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "n1",
                artifact_name: "spec",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("# 初始方案\n缺少回滚说明".into()),
        )
        .unwrap();
    let apr = engine
        .request_artifact_review(flow_id, "n1", "n1.spec", Some(1), Some("方案评审"))
        .unwrap();
    engine
        .submit_approval(
            &apr.approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "请补充回滚方案".into(),
                comments: vec![DraftInlineComment {
                    file_path: "spec.md".into(),
                    side: DiffSide::New,
                    line_start: 1,
                    line_end: 2,
                    quoted_snippet: "初始方案".into(),
                    body: "Blocker: 缺少灰度与回滚策略".into(),
                    severity: CommentSeverity::Blocker,
                }],
            },
        )
        .unwrap();

    // 2) PreToolUse 拦截危险命令 -> harness_violation
    let exec_claims = make_claims("ws-p4-inc", flow_id, RunRole::Executor, Some("n1"));
    let pre_resp = handler
        .handle(
            &exec_claims,
            IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"cat .env"}"#.into(),
                call_id: Some("c-1".into()),
            },
        )
        .await;
    match pre_resp {
        IpcResponse::Ok { data } => assert_eq!(data["decision"].as_str(), Some("deny")),
        other => panic!("期望 HookPreTool deny，实际: {other:?}"),
    }

    // 3) & 4) PostToolUse 同指纹连击：第 3 次 Warn，第 4 次 TriggerReset（context_reset），再 3 次 CircuitBreak（doom_loop_repeated_error）
    for idx in 1..=7 {
        let _ = handler
            .handle(
                &exec_claims,
                IpcCommand::HookPostTool {
                    tool_name: "Bash".into(),
                    call_id: Some(format!("c-err-{idx}")),
                    is_error: true,
                    output_preview: "fatal: compilation error in foo.rs:42".into(),
                    input_preview: Some("cargo test".into()),
                },
            )
            .await;
    }

    let incidents = engine
        .store()
        .list_incidents(Some("ws-p4-inc"), Some(flow_id), None, None, None)
        .unwrap();
    let has_review_blocker = incidents
        .iter()
        .any(|i| i.category == IncidentCategory::HumanCorrection && i.code == "review_blocker");
    let has_harness_violation = incidents
        .iter()
        .any(|i| i.category == IncidentCategory::HarnessViolation);
    let has_context_reset = incidents
        .iter()
        .any(|i| i.category == IncidentCategory::LoopPathology && i.code == "context_reset");
    let has_doom_loop = incidents
        .iter()
        .any(|i| i.category == IncidentCategory::LoopPathology && i.code == "doom_loop_repeated_error");

    assert!(has_review_blocker, "缺少 review_blocker incident: {incidents:?}");
    assert!(has_harness_violation, "缺少 harness_violation incident: {incidents:?}");
    assert!(has_context_reset, "缺少 context_reset incident: {incidents:?}");
    assert!(has_doom_loop, "缺少 doom_loop_repeated_error incident: {incidents:?}");

    let jsonl_path = engine
        .vault()
        .flow_dir(flow_id)
        .join(".zf-audit")
        .join("incidents.jsonl");
    assert!(jsonl_path.is_file(), "应生成 .zf-audit/incidents.jsonl");
    let line_count = fs::read_to_string(&jsonl_path)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    assert_eq!(
        line_count,
        incidents.len(),
        "incidents.jsonl 行数应与 SQLite 记录数一致"
    );
}

#[tokio::test]
async fn eval_export_and_before_after_comparison_with_overlay() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, handler) = setup_engine(&tmp, "ws-p4-eval");
    let flow_id = "flow-p4-eval";
    let wf_id = "wf-eval";
    engine
        .start_flow(flow_id, &simple_wf_yaml(wf_id), serde_json::json!({}))
        .unwrap();

    // 构造一条阻止 custom_forbidden_cmd 的 HarnessViolation Incident 并导出为 EvalCase
    let inc = engine
        .record_incident(IncidentRecord {
            flow_id: flow_id.into(),
            node_key: Some("n1".into()),
            category: IncidentCategory::HarnessViolation,
            code: "custom_forbidden_hit".into(),
            severity: IncidentSeverity::High,
            summary: "禁止执行 custom_forbidden_cmd".into(),
            evidence_json: serde_json::json!({
                "tool_name": "Bash",
                "arguments_json": r#"{"command":"custom_forbidden_cmd --force"}"#,
            }),
            ..Default::default()
        })
        .unwrap();
    let inc_case = export_eval_from_incident(&engine, &inc.incident_id).unwrap();

    // 对交付件登记 v1 / v2 并导出 Golden Eval 用例
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "n1",
                artifact_name: "spec",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("初版草稿，无标题".into()),
        )
        .unwrap();
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "n1",
                artifact_name: "spec",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("## 目标\n完成评测\n\n## 验收\n回归通过".into()),
        )
        .unwrap();
    let art_case = export_eval_from_artifact(&engine, flow_id, "n1.spec").unwrap();
    assert!(art_case.expected_blob_hash.is_some());

    // 创建并应用 hook_rule overlay，使 custom_forbidden_cmd 被拦截
    let prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "hook_rule".into(),
            target_ref: "active.json".into(),
            root_cause: "missing_guardrail".into(),
            title: "拦截 custom_forbidden_cmd".into(),
            diagnosis: "出现危险自定义命令执行".into(),
            proposed_patch: serde_json::json!({
                "extra_denied_shell_substrings": ["custom_forbidden_cmd"]
            })
            .to_string(),
            expected_gain: "阻断危险命令".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec![format!("incident:{}", inc.incident_id)],
            parent_proposal_id: None,
        },
    );
    let overlay = engine
        .store()
        .get_evolution_overlay_by_proposal(&prop.proposal_id)
        .unwrap()
        .unwrap();

    // 运行 EvalSuite：hook_pre_tool 应从 baseline=fail 变为 candidate=pass
    let report = run_eval_suite(&engine, Some(wf_id), Some(&overlay.overlay_id)).unwrap();
    assert_eq!(report.total_cases, 2);
    assert!(
        report.fixed_cases.contains(&inc_case.case_id),
        "hook_pre_tool 用例应进入 fixed_cases: {report:?}"
    );
    assert!(report.regressed_cases.is_empty(), "不应出现回归用例: {report:?}");
    assert_eq!(report.baseline_passed, 1);
    assert_eq!(report.candidate_passed, 2);

    // 验证 IPC EvalList / EvalRun
    let human = make_claims("ws-p4-eval", flow_id, RunRole::Human, None);
    match handler
        .handle(
            &human,
            IpcCommand::EvalList {
                workflow_id: Some(wf_id.into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => assert_eq!(data["count"].as_u64(), Some(2)),
        other => panic!("期望 EvalList Ok，实际: {other:?}"),
    }
    match handler
        .handle(
            &human,
            IpcCommand::EvalRun {
                workflow_id: Some(wf_id.into()),
                candidate_overlay_id: Some(overlay.overlay_id.clone()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["candidate_passed"].as_u64(), Some(2));
        }
        other => panic!("期望 EvalRun Ok，实际: {other:?}"),
    }
}

#[tokio::test]
async fn fleet_audit_aggregates_multiple_flows_and_filters_by_model() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, handler) = setup_engine(&tmp, "ws-p4-audit");

    let f1 = "flow-audit-1";
    let f2 = "flow-audit-2";
    engine
        .start_flow(f1, &simple_wf_yaml("wf-a"), serde_json::json!({}))
        .unwrap();
    engine
        .start_flow(f2, &simple_wf_yaml("wf-b"), serde_json::json!({}))
        .unwrap();

    // f1: n1.spec 一次直过（model-alpha / tpl-v1）
    let mut a1 = engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id: f1,
                node_key: "n1",
                artifact_name: "spec",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("# v1".into()),
        )
        .unwrap();
    a1.version = 1;
    a1.model_id = Some("model-alpha".into());
    a1.template_version = Some("tpl-v1".into());
    // 写入一条携带 model_id / template_version 的新版本（用 store.insert_artifact_version）
    let mut a1_rec = a1.clone();
    a1_rec.version = 1;
    // 先通过 SQLite 已存在的 n1.spec 记录检查：为避免主键冲突，改插入 n2.report
    let mut r1 = engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id: f1,
                node_key: "n2",
                artifact_name: "report",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("# r1".into()),
        )
        .unwrap();
    r1.model_id = Some("model-alpha".into());
    r1.template_version = Some("tpl-v1".into());
    // 删除重插以覆盖 model_id / template_version（store 仅提供 insert）
    let mut a1_v2 = a1_rec;
    a1_v2.artifact_key = "n1.extra".into();
    a1_v2.model_id = Some("model-alpha".into());
    a1_v2.template_version = Some("tpl-v1".into());
    engine.store().insert_artifact_version(&a1_v2).unwrap();

    // f2: n1.spec 修订 2 次（model-beta / tpl-v2）
    let mut b1 = engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id: f2,
                node_key: "n1",
                artifact_name: "spec",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some("# b v1".into()),
        )
        .unwrap();
    b1.artifact_key = "n1.beta".into();
    b1.version = 1;
    b1.model_id = Some("model-beta".into());
    b1.template_version = Some("tpl-v2".into());
    engine.store().insert_artifact_version(&b1).unwrap();
    let mut b2 = b1.clone();
    b2.version = 2;
    engine.store().insert_artifact_version(&b2).unwrap();

    // 写入 3 条 incident（2 条 model-beta，1 条 model-alpha）
    for (fid, mid, tv, code) in [
        (f1, "model-alpha", "tpl-v1", "inc_a"),
        (f2, "model-beta", "tpl-v2", "inc_b"),
        (f2, "model-beta", "tpl-v2", "inc_b"),
    ] {
        engine
            .record_incident(IncidentRecord {
                flow_id: fid.into(),
                node_key: Some("n1".into()),
                category: IncidentCategory::ProtocolMistake,
                code: code.into(),
                severity: IncidentSeverity::Medium,
                summary: code.into(),
                model_id: Some(mid.into()),
                template_version: Some(tv.into()),
                ..Default::default()
            })
            .unwrap();
    }

    let report = fleet_audit(&engine, &FleetAuditFilter::default()).unwrap();
    assert_eq!(report.flows_count, 2);
    assert_eq!(report.total_incidents, 3);
    assert_eq!(report.top_incidents[0].code, "inc_b");
    assert_eq!(report.top_incidents[0].count, 2);
    assert!(report.by_model.iter().any(|g| g.key == "model-alpha" && g.incidents_count == 1));
    assert!(report.by_model.iter().any(|g| g.key == "model-beta" && g.incidents_count == 2));
    assert!(report.by_template_version.iter().any(|g| g.key == "tpl-v2"));
    assert!(report.artifact_first_pass_rate > 0.0 && report.artifact_first_pass_rate < 1.0);
    assert!(report.avg_artifact_versions > 1.0);

    // 按 model_id 过滤收窄
    let filtered = fleet_audit(
        &engine,
        &FleetAuditFilter {
            model_id: Some("model-beta".into()),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(filtered.total_incidents, 2);
    assert_eq!(filtered.artifacts_total, 1);
    assert_eq!(filtered.artifact_first_pass_rate, 0.0);
    assert!((filtered.avg_artifact_versions - 2.0).abs() < 1e-6);

    // IPC 校验
    let human = make_claims("ws-p4-audit", f1, RunRole::Human, None);
    match handler
        .handle(
            &human,
            IpcCommand::FleetAudit {
                workflow_id: None,
                model_id: Some("model-beta".into()),
                template_version: None,
                category: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["total_incidents"].as_u64(), Some(2));
        }
        other => panic!("期望 FleetAudit Ok，实际: {other:?}"),
    }
}

#[tokio::test]
async fn evolution_overlays_prompt_hook_playbook_rollback_natural_selection_and_rbac() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, handler) = setup_engine(&tmp, "ws-p4-ov");
    let flow_id = "flow-p4-ov";
    engine
        .start_flow(flow_id, &simple_wf_yaml("wf-ov"), serde_json::json!({}))
        .unwrap();

    let evo_dir = resolve_evolution_home_dir(engine.vault());
    let home_dir = evo_dir.parent().unwrap().to_path_buf();

    // 1) prompt 靶点：非法 minijinja 语法必须在 verify 阶段被直接拒收
    let bad_prop = engine
        .propose_rsi(RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "context_efficiency".into(),
            patch_target: "prompt".into(),
            target_ref: "notify/finish_nudge.md.j2".into(),
            root_cause: "under_specified_prompt".into(),
            title: "非法模板".into(),
            diagnosis: "测试语法门禁".into(),
            proposed_patch: "{% if nudge_count > 0 }未闭合标签".into(),
            expected_gain: "无".into(),
            regression_risk: None,
            evidence_citations: vec!["event:1".into()],
            parent_proposal_id: None,
        })
        .unwrap();
    let bad_verified = engine.verify_rsi_proposal(&bad_prop.proposal_id).unwrap();
    assert_eq!(
        bad_verified.eval_status, "failed",
        "非法 minijinja 模板语法应在 verify 阶段被判定为 failed: {:?}",
        bad_verified
    );
    assert_ne!(bad_verified.status, "verified");
    assert!(
        bad_verified
            .critic_notes
            .as_deref()
            .unwrap_or("")
            .contains("语法校验失败"),
        "应返回语法校验失败说明: {:?}",
        bad_verified.critic_notes
    );

    // 合法 prompt 覆写：apply -> render 命中 EvolutionOverlay -> rollback -> 恢复 Builtin
    let good_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "context_efficiency".into(),
            patch_target: "prompt".into(),
            target_ref: "notify/finish_nudge.md.j2".into(),
            root_cause: "under_specified_prompt".into(),
            title: "收口提醒强化".into(),
            diagnosis: "提醒不够明确".into(),
            proposed_patch: "[EVOLVED] 节点 {{ node_key }} 请立刻登记产物 ({{ nudge_count }}/{{ max_nudges }})".into(),
            expected_gain: "降低遗漏".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["event:1".into()],
            parent_proposal_id: None,
        },
    );
    let vm = FinishNudgeVm {
        nudge_count: 1,
        max_nudges: 3,
        node_key: "n1".into(),
    };
    let rendered = render_prompt_with_home(Some(&home_dir), PromptTemplate::FinishNudge, &vm);
    assert!(
        matches!(rendered.source, TemplateSource::EvolutionOverlay(_)),
        "apply 后应命中 EvolutionOverlay，实际: {:?}",
        rendered.source
    );
    assert!(rendered.text.contains("[EVOLVED] 节点 n1"));

    engine
        .transition_rsi_proposal(&good_prop.proposal_id, "rollback", Some("测试回滚"), "human")
        .unwrap();
    let after_rb = render_prompt_with_home(Some(&home_dir), PromptTemplate::FinishNudge, &vm);
    assert_eq!(after_rb.source, TemplateSource::Builtin);
    let prompt_ov = engine
        .store()
        .get_evolution_overlay_by_proposal(&good_prop.proposal_id)
        .unwrap()
        .unwrap();
    assert_eq!(prompt_ov.status, OverlayStatus::RolledBack);

    // 2) hook_rule 靶点：apply 生效拦截 -> rollback 解除拦截
    let hook_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "hook_rule".into(),
            target_ref: "active.json".into(),
            root_cause: "missing_guardrail".into(),
            title: "拦截危险标记".into(),
            diagnosis: "需新增规则".into(),
            proposed_patch: serde_json::json!({
                "extra_denied_shell_substrings": ["danger_token_xyz"]
            })
            .to_string(),
            expected_gain: "拦截风险命令".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["event:2".into()],
            parent_proposal_id: None,
        },
    );
    let mut opts_on = PreToolRuleOptions {
        workspace_root: Some(engine.workspace_root().clone()),
        ..Default::default()
    };
    apply_evolution_hook_overlays(&mut opts_on, Some(&home_dir));
    assert!(matches!(
        evaluate_pre_tool("Bash", r#"{"command":"echo danger_token_xyz"}"#, &opts_on),
        PreToolVerdict::Deny(_)
    ));

    engine
        .transition_rsi_proposal(&hook_prop.proposal_id, "rollback", Some("解除规则"), "human")
        .unwrap();
    let mut opts_off = PreToolRuleOptions {
        workspace_root: Some(engine.workspace_root().clone()),
        ..Default::default()
    };
    apply_evolution_hook_overlays(&mut opts_off, Some(&home_dir));
    assert!(matches!(
        evaluate_pre_tool("Bash", r#"{"command":"echo danger_token_xyz"}"#, &opts_off),
        PreToolVerdict::Allow
    ));

    // 3) memory_playbook 靶点：apply 后可被 load_playbook_lessons_for_node 读出，且 overlay 为 active
    let pb_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "quality_and_verification".into(),
            patch_target: "memory_playbook".into(),
            target_ref: "n1".into(),
            root_cause: "under_specified_prompt".into(),
            title: "登记前自检交付件".into(),
            diagnosis: "易遗漏章节".into(),
            proposed_patch: "登记 spec 前确认包含目标与回滚小节".into(),
            expected_gain: "提升一次通过率".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["event:3".into()],
            parent_proposal_id: None,
        },
    );
    let lessons = engine.load_playbook_lessons_for_node("wf-ov", "n1", &[]);
    assert!(
        lessons
            .iter()
            .any(|l| l.rule_body.contains("登记 spec 前确认包含目标与回滚小节")),
        "未读取到新 Playbook 经验: {lessons:?}"
    );
    let pb_ov = engine
        .store()
        .get_evolution_overlay_by_proposal(&pb_prop.proposal_id)
        .unwrap()
        .unwrap();
    assert_eq!(pb_ov.status, OverlayStatus::Active);

    // 4) 自然选择淘汰：累计注入 20 次且激活后仍出现新 Incident -> 自动标 Ineffective
    for _ in 0..20 {
        engine
            .store()
            .increment_overlay_injected_counts(&[pb_ov.overlay_id.clone()])
            .unwrap();
    }
    std::thread::sleep(std::time::Duration::from_millis(10));
    engine
        .record_incident(IncidentRecord {
            flow_id: flow_id.into(),
            node_key: Some("n1".into()),
            category: IncidentCategory::ProtocolMistake,
            code: "still_failing".into(),
            severity: IncidentSeverity::Medium,
            summary: "激活后仍出现同类失误".into(),
            ..Default::default()
        })
        .unwrap();
    let marked = engine.evaluate_overlay_natural_selection(20).unwrap();
    assert!(
        marked.iter().any(|o| o.overlay_id == pb_ov.overlay_id),
        "自然选择应淘汰未改善的 overlay"
    );
    let human = make_claims("ws-p4-ov", flow_id, RunRole::Human, None);
    match handler
        .handle(
            &human,
            IpcCommand::RsiOverlays {
                status: Some("ineffective".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["count"].as_u64(), Some(1));
        }
        other => panic!("期望 RsiOverlays Ok，实际: {other:?}"),
    }

    // 5) Executor RBAC 拦截
    let exec = make_claims("ws-p4-ov", flow_id, RunRole::Executor, Some("n1"));
    assert!(check_rbac(
        &exec,
        &IpcCommand::FleetAudit {
            workflow_id: None,
            model_id: None,
            template_version: None,
            category: None,
        }
    )
    .is_err());
    assert!(check_rbac(
        &exec,
        &IpcCommand::EvalRun {
            workflow_id: None,
            candidate_overlay_id: None,
        }
    )
    .is_err());
    assert!(check_rbac(&exec, &IpcCommand::ReplayFlow { flow_id: None }).is_err());
    assert!(check_rbac(&exec, &IpcCommand::RsiOverlays { status: None }).is_err());
}

#[tokio::test]
async fn remaining_five_evolution_overlays_apply_and_rollback_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _handler) = setup_engine(&tmp, "ws-p4-8of8");
    let flow_id = "flow-p4-8of8";
    let base_wf = simple_wf_yaml("wf-8of8");
    engine
        .start_flow(flow_id, &base_wf, serde_json::json!({}))
        .unwrap();
    let evo_dir = resolve_evolution_home_dir(engine.vault());
    let home_dir = evo_dir.parent().unwrap().to_path_buf();

    // 1) artifact_template：apply 后落盘至 evolution/templates/，rollback 后删除
    let tpl_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "quality_and_verification".into(),
            patch_target: "artifact_template".into(),
            target_ref: "custom/report.md".into(),
            root_cause: "under_specified_prompt".into(),
            title: "补充报告回滚模板小节".into(),
            diagnosis: "报告模板缺少回滚小节".into(),
            proposed_patch: "# 报告\n\n## 结论\n\n## 回滚策略\n".into(),
            expected_gain: "减少遗漏回滚章节".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["node:n1".into()],
            parent_proposal_id: None,
        },
    );
    let tpl_dest = evo_dir.join("templates/custom/report.md");
    assert!(tpl_dest.is_file());
    assert!(fs::read_to_string(&tpl_dest).unwrap().contains("回滚策略"));
    engine
        .transition_rsi_proposal(&tpl_prop.proposal_id, "rollback", Some("回滚测试"), "human")
        .unwrap();
    assert!(!tpl_dest.is_file());

    // 2) capability：apply 后 apply_evolution_capability_overlays 真生效，rollback 后恢复
    let cap_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "capability".into(),
            target_ref: "n1.json".into(),
            root_cause: "missing_guardrail".into(),
            title: "收紧 n1 节点为只读 Shell".into(),
            diagnosis: "n1 越权修改了工作区".into(),
            proposed_patch: r#"{"shell_mode":"readonly","write_scope":"stage_only"}"#.into(),
            expected_gain: "防止误写仓库".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["node:n1".into()],
            parent_proposal_id: None,
        },
    );
    let mut cap_opts = PreToolRuleOptions::default();
    zf_contracts::hook_rules::apply_evolution_capability_overlays(
        &mut cap_opts,
        Some(&home_dir),
        &["n1"],
    );
    assert_eq!(cap_opts.shell_mode, Some(zf_contracts::agent::ShellMode::Readonly));
    assert_eq!(cap_opts.write_scope, Some(zf_contracts::agent::WriteScope::StageOnly));
    engine
        .transition_rsi_proposal(&cap_prop.proposal_id, "rollback", Some("回滚测试"), "human")
        .unwrap();
    let mut cap_opts_after = PreToolRuleOptions::default();
    zf_contracts::hook_rules::apply_evolution_capability_overlays(
        &mut cap_opts_after,
        Some(&home_dir),
        &["n1"],
    );
    assert!(cap_opts_after.shell_mode.is_none());

    // 3) skill：apply 后落盘至 evolution/skills/<id>/SKILL.md，rollback 后删除
    let skill_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "skill_adherence".into(),
            patch_target: "skill".into(),
            target_ref: "demo-skill/SKILL.md".into(),
            root_cause: "under_specified_prompt".into(),
            title: "增强技能核查清单".into(),
            diagnosis: "技能缺少验收步骤".into(),
            proposed_patch: "---\nname: demo-skill\n---\n# 步骤\n先检查再提交。\n".into(),
            expected_gain: "提升执行一致性".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["node:n1".into()],
            parent_proposal_id: None,
        },
    );
    let skill_dest = evo_dir.join("skills/demo-skill/SKILL.md");
    assert!(skill_dest.is_file());
    engine
        .transition_rsi_proposal(&skill_prop.proposal_id, "rollback", Some("回滚测试"), "human")
        .unwrap();
    assert!(!skill_dest.is_file());

    // 4) workflow_dsl：apply 后 resolve_evolution_workflow_yaml 返回覆写版本，rollback 后恢复
    let patched_wf = base_wf.replace("orchestration_mode: deterministic", "orchestration_mode: supervised");
    let wf_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "plan_adherence".into(),
            patch_target: "workflow_dsl".into(),
            target_ref: "wf-8of8.zf.yaml".into(),
            root_cause: "loop_bound_issue".into(),
            title: "切换为监督波次模式".into(),
            diagnosis: "需编排者把关波次合并".into(),
            proposed_patch: patched_wf.clone(),
            expected_gain: "降低跨节点返工".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["node:n1".into()],
            parent_proposal_id: None,
        },
    );
    let resolved_on = zf_engine::resolve_evolution_workflow_yaml(Some(&home_dir), "wf-8of8")
        .expect("应命中 workflow_dsl 演化覆写");
    assert!(resolved_on.contains("orchestration_mode: supervised"));
    assert!(engine
        .resolve_workflow_yaml_with_evolution("wf-8of8", &base_wf)
        .contains("orchestration_mode: supervised"));
    engine
        .transition_rsi_proposal(&wf_prop.proposal_id, "rollback", Some("回滚测试"), "human")
        .unwrap();
    assert!(zf_engine::resolve_evolution_workflow_yaml(Some(&home_dir), "wf-8of8").is_none());

    // 5) tool_cli：apply 后 CLI 引导与危险子串同时生效，rollback 后恢复
    let cli_prop = propose_verify_approve_apply(
        &engine,
        RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "tool_cli".into(),
            target_ref: "zf-guard.json".into(),
            root_cause: "tool_schema_mismatch".into(),
            title: "补充 CLI 规范并拦截危险参数".into(),
            diagnosis: "多次误用危险 CLI 选项".into(),
            proposed_patch: r#"{"cli_guidance":["提交前先执行 zf status 确认当前节点"],"denied_cli_substrings":["--force-unsafe-wipe"]}"#.into(),
            expected_gain: "降低 CLI 误调用".into(),
            regression_risk: Some("低".into()),
            evidence_citations: vec!["node:n1".into()],
            parent_proposal_id: None,
        },
    );
    let cli_spec = zf_contracts::hook_rules::load_evolution_tool_cli_overlays(Some(&home_dir));
    assert!(cli_spec.cli_guidance.iter().any(|s| s.contains("zf status")));
    let mut cli_opts = PreToolRuleOptions::default();
    zf_contracts::hook_rules::apply_evolution_tool_cli_hook_overlays(&mut cli_opts, Some(&home_dir));
    assert!(matches!(
        evaluate_pre_tool("Bash", r#"{"command":"zf foo --force-unsafe-wipe"}"#, &cli_opts),
        PreToolVerdict::Deny(_)
    ));
    engine
        .transition_rsi_proposal(&cli_prop.proposal_id, "rollback", Some("回滚测试"), "human")
        .unwrap();
    let mut cli_opts_after = PreToolRuleOptions::default();
    zf_contracts::hook_rules::apply_evolution_tool_cli_hook_overlays(&mut cli_opts_after, Some(&home_dir));
    assert!(cli_opts_after.extra_denied_shell_patterns.is_empty());
}

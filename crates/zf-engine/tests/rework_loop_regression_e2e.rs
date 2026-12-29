use std::fs;
use std::path::PathBuf;

use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{
    ApprovalVerdict, CommentSeverity, DiffSide, DraftInlineComment, GraphPatchOp, GraphPatchTx,
    LedgerEntryKind, RunRole, RunTokenClaims, ThreadStatus,
};
use zf_engine::{EngineIpcHandler, RegisterArtifactParams, WorkflowEngine};
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

/// 复刻 20261229-9d1a 真实故障拓扑：
/// start -> scope-clarify -> evidence-gather -> synthesis-draft -> fact-audit -> end
/// 以及返工边 fact-audit:error -> synthesis-draft（max_reworks: 2），
/// 额外挂载 manual-skip-probe 验证人工 GraphPatchOp::SkipNode 不会被返工重激活误复活。
const REWORK_TOPOLOGY_YAML: &str = r#"
schema: zeroflow/v1
id: research-rework-regression
name: 返工环与门禁回归测试流
version: 1.0.0
security_floor:
  allow_orchestrator_patch: true
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: scope-clarify
    order: 1
    name: 范围澄清
    kind: task
    depends_on: [start]
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: evidence-gather
    order: 2
    name: 证据采集
    kind: task
    depends_on: [scope-clarify]
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: synthesis-draft
    order: 3
    name: 综合撰稿
    kind: task
    depends_on: [evidence-gather]
    artifacts:
      - name: report
        type: markdown
        path: report.md
        required: true
        review_required: true
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: manual-skip-probe
    order: 4
    name: 人工跳过探针
    kind: task
    depends_on: [synthesis-draft]
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: fact-audit
    order: 5
    name: 事实核查
    kind: task
    depends_on: [synthesis-draft]
    on_failure:
      rework_to: synthesis-draft
      max_reworks: 2
    outputs:
      - id: next
        kind: next
        label: 通过
      - id: error
        kind: error
        label: 退回修改
  - id: end
    order: 6
    name: 结束
    kind: end
    depends_on: [fact-audit, manual-skip-probe]
transitions:
  - from: fact-audit:error
    to: synthesis-draft
    label: 核查不通过返工
"#;

fn make_orchestrator_claims(ws_id: &str, flow_id: &str) -> RunTokenClaims {
    RunTokenClaims {
        token_id: "tok-orch".into(),
        role: RunRole::Orchestrator,
        workspace_id: ws_id.into(),
        flow_id: flow_id.into(),
        node_key: None,
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
    }
}

fn complete_synthesis_with_approval(
    engine: &WorkflowEngine,
    flow_id: &str,
    content: &str,
    summary: &str,
    resolve_open_blockers: bool,
) -> Result<String, zf_engine::EngineError> {
    let art = engine.register_artifact_with_content(
        RegisterArtifactParams {
            flow_id,
            node_key: "synthesis-draft",
            artifact_name: "report",
            from_path: None,
            from_git: false,
            registered_by: "writer",
        },
        Some(content.to_string()),
    )?;
    let apr = engine.request_artifact_review(
        flow_id,
        "synthesis-draft",
        "synthesis-draft.report",
        Some(art.version),
        None,
    )?;
    engine.submit_approval(
        &apr.approval_id,
        ApprovalVerdict::Approve {
            summary: Some(summary.into()),
            resolve_open_blockers,
        },
    )?;
    engine.report_node_completion(
        flow_id,
        "synthesis-draft",
        "next",
        summary,
        vec!["synthesis-draft.report".into()],
        serde_json::json!({}),
    )?;
    engine.complete_node_with_output(flow_id, "synthesis-draft", Some("next"), Some(summary))?;
    Ok(apr.approval_id)
}

#[tokio::test]
async fn e2e_rework_loop_reactivation_blocker_gate_and_budget_exhaustion() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("rework_reg.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-reg", "ReworkReg", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "20261229-reg1";
    engine
        .start_flow(flow_id, REWORK_TOPOLOGY_YAML, serde_json::json!({}))
        .unwrap();

    // 先推进前置节点 scope-clarify -> evidence-gather -> synthesis-draft
    engine.dispatch_node(flow_id, "scope-clarify").unwrap();
    engine
        .complete_node_with_output(flow_id, "scope-clarify", Some("next"), Some("范围确定"))
        .unwrap();
    engine.dispatch_node(flow_id, "evidence-gather").unwrap();
    engine
        .complete_node_with_output(flow_id, "evidence-gather", Some("next"), Some("证据齐备"))
        .unwrap();

    // 通过运行期热改图人工跳过 manual-skip-probe（active_output = Some("next")）
    engine
        .apply_graph_patch_tx(
            flow_id,
            GraphPatchTx {
                scope_node_key: None,
                reason: "回归测试：验证人工跳过节点不被返工误复活".into(),
                ops: vec![GraphPatchOp::SkipNode {
                    node_key: "manual-skip-probe".into(),
                    reason: Some("人工豁免".into()),
                }],
            },
            "orchestrator",
        )
        .unwrap();
    let skipped_probe = store.get_node(flow_id, "manual-skip-probe").unwrap();
    assert_eq!(skipped_probe.status, "skipped");
    assert_eq!(skipped_probe.active_output.as_deref(), Some("next"));

    // 1. 人工打回与自动返工隔离计数
    engine.dispatch_node(flow_id, "synthesis-draft").unwrap();
    let v1 = engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "synthesis-draft",
                artifact_name: "report",
                from_path: None,
                from_git: false,
                registered_by: "writer",
            },
            Some("# 报告 v1\n第一段结论待核实。\n".into()),
        )
        .unwrap();
    let apr1 = engine
        .request_artifact_review(
            flow_id,
            "synthesis-draft",
            "synthesis-draft.report",
            Some(v1.version),
            None,
        )
        .unwrap();
    let rej = engine
        .submit_approval(
            &apr1.approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "存在未核实表述".into(),
                comments: vec![DraftInlineComment {
                    file_path: "report.md".into(),
                    side: DiffSide::New,
                    line_start: 2,
                    line_end: 2,
                    quoted_snippet: "第一段结论待核实。".into(),
                    body: "请补充权威来源".into(),
                    severity: CommentSeverity::Blocker,
                }],
            },
        )
        .unwrap();
    assert_eq!(rej.created_threads.len(), 1);
    let blocker_tid = rej.created_threads[0].thread_id.clone();

    let draft_after_reject = store.get_node(flow_id, "synthesis-draft").unwrap();
    assert_eq!(draft_after_reject.review_rework_count, 1);
    assert_eq!(draft_after_reject.rework_count, 0);
    assert!(draft_after_reject.human_turns > 0);

    // 2. 未核销 Blocker 审批门禁 + 一键核销放行
    engine.dispatch_node(flow_id, "synthesis-draft").unwrap();
    let v2 = engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "synthesis-draft",
                artifact_name: "report",
                from_path: None,
                from_git: false,
                registered_by: "writer",
            },
            Some("# 报告 v2\n第一段结论已补充来源。\n".into()),
        )
        .unwrap();
    let apr2 = engine
        .request_artifact_review(
            flow_id,
            "synthesis-draft",
            "synthesis-draft.report",
            Some(v2.version),
            None,
        )
        .unwrap();
    let blocked_err = engine.submit_approval(
        &apr2.approval_id,
        ApprovalVerdict::Approve {
            summary: Some("试图绕过 Blocker".into()),
            resolve_open_blockers: false,
        },
    );
    assert!(blocked_err.is_err(), "存在未核销 Blocker 时不允许直接 approve");

    // 启用 resolve_open_blockers: true 后自动核销并放行
    engine
        .submit_approval(
            &apr2.approval_id,
            ApprovalVerdict::Approve {
                summary: Some("确认并核销 Blocker".into()),
                resolve_open_blockers: true,
            },
        )
        .unwrap();
    let threads = store
        .list_review_threads(flow_id, Some("synthesis-draft.report"))
        .unwrap();
    let t = threads
        .iter()
        .find(|x| x.thread_id == blocker_tid)
        .expect("应找到原 Blocker 线程");
    assert_eq!(t.status, ThreadStatus::Resolved);
    assert!(
        t.comments.len() >= 2 && t.comments.last().unwrap().author == "system",
        "自动核销应追加系统评论"
    );

    engine
        .report_node_completion(
            flow_id,
            "synthesis-draft",
            "next",
            "撰稿 v2 通过",
            vec!["synthesis-draft.report".into()],
            serde_json::json!({}),
        )
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "synthesis-draft", Some("next"), Some("撰稿 v2 通过"))
        .unwrap();

    // 3. fact-audit 首次走 error -> 自动触发 synthesis-draft 返工（rework_count == 1）
    assert_eq!(store.get_node(flow_id, "fact-audit").unwrap().status, "ready");
    engine.dispatch_node(flow_id, "fact-audit").unwrap();
    engine
        .complete_node_with_output(flow_id, "fact-audit", Some("error"), Some("统计口径不一致"))
        .unwrap();
    let draft_rw1 = store.get_node(flow_id, "synthesis-draft").unwrap();
    assert_eq!(draft_rw1.status, "reworking");
    assert_eq!(draft_rw1.rework_count, 1);
    assert_eq!(draft_rw1.review_rework_count, 1);

    // 模拟旧缺陷场景：end 已被分支裁剪为 skipped（active_output = None）
    let mut end_node = store.get_node(flow_id, "end").unwrap();
    end_node.status = "skipped".into();
    end_node.active_output = None;
    end_node.finished_at = None;
    store.upsert_node(&end_node).unwrap();

    // synthesis-draft 返工完成并走 next -> fact-audit 自动复位解锁为 ready，end 复位为 pending，人工跳过节点保持 skipped
    engine.dispatch_node(flow_id, "synthesis-draft").unwrap();
    complete_synthesis_with_approval(
        &engine,
        flow_id,
        "# 报告 v3\n口径已对齐。\n",
        "撰稿 v3 修复",
        false,
    )
    .unwrap();
    assert_eq!(
        store.get_node(flow_id, "fact-audit").unwrap().status,
        "ready",
        "上游返工完成后 fact-audit 必须自动复位并解锁为 ready"
    );
    assert_eq!(
        store.get_node(flow_id, "end").unwrap().status,
        "pending",
        "分支裁剪跳过的 end 必须复位为 pending 避免假死"
    );
    let probe_after_rw = store.get_node(flow_id, "manual-skip-probe").unwrap();
    assert_eq!(probe_after_rw.status, "skipped");
    assert_eq!(probe_after_rw.active_output.as_deref(), Some("next"));

    // 4. fact-audit 第 2 次走 error -> 消耗第 2/2 预算（rework_count == 2）
    engine.dispatch_node(flow_id, "fact-audit").unwrap();
    engine
        .complete_node_with_output(flow_id, "fact-audit", Some("error"), Some("仍有细节误差"))
        .unwrap();
    assert_eq!(
        store.get_node(flow_id, "synthesis-draft").unwrap().rework_count,
        2
    );

    // synthesis-draft 完成第 2 轮返工后，fact-audit 再次自动回到 ready
    engine.dispatch_node(flow_id, "synthesis-draft").unwrap();
    complete_synthesis_with_approval(
        &engine,
        flow_id,
        "# 报告 v4\n全部误差已修正。\n",
        "撰稿 v4 修复",
        false,
    )
    .unwrap();
    assert_eq!(
        store.get_node(flow_id, "fact-audit").unwrap().status,
        "ready"
    );

    // 5. 第 3 次触发 error -> 达到 max_reworks=2，必须平滑熔断而非报错锁死
    engine.dispatch_node(flow_id, "fact-audit").unwrap();
    engine
        .complete_node_with_output(flow_id, "fact-audit", Some("error"), Some("超出预算验证"))
        .unwrap();
    let events = store.list_events(flow_id).unwrap();
    assert!(
        events.iter().any(|e| e.event_type == "rework_budget_exhausted"),
        "达到 max_reworks 时应记录 rework_budget_exhausted 事件"
    );
    let ledger = store.list_ledger_entries(flow_id, None, None, None).unwrap();
    assert!(
        ledger
            .iter()
            .any(|l| l.kind == LedgerEntryKind::Escalation && l.summary.contains("max_reworks=2")),
        "达到 max_reworks 时应写入 Escalation 账本记录"
    );

    // 校验 flow status 返回的 rework_budgets 同时披露两侧计数
    let handler = EngineIpcHandler {
        engine: engine.clone(),
    };
    let claims = make_orchestrator_claims("ws-reg", flow_id);
    let IpcResponse::Ok { data: status_data } = handler
        .handle_with_notifier(
            &claims,
            IpcCommand::FlowStatus {
                scope: None,
                include_events: false,
                events_limit: None,
            },
            None,
        )
        .await
    else {
        panic!("FlowStatus 应返回成功");
    };
    let budgets = status_data["rework_budgets"]
        .as_array()
        .expect("rework_budgets 应为数组");
    let pair = budgets
        .iter()
        .find(|b| b["source_node"] == "fact-audit" && b["target_node"] == "synthesis-draft")
        .expect("应包含 fact-audit -> synthesis-draft 预算条目");
    assert_eq!(pair["max_reworks"], 2);
    assert_eq!(pair["target_rework_count"], 2);
    assert_eq!(pair["target_review_rework_count"], 1);
    assert_eq!(pair["source_rework_count"], 0);
    assert_eq!(pair["remaining_reworks"], 0);

    // 6. 最终人工裁决后重跑 fact-audit 走 next -> end 自动解锁为 ready 并收敛到 completed
    engine
        .trigger_rework(flow_id, "fact-audit", "人工复核后重新核查", 5)
        .unwrap();
    engine.dispatch_node(flow_id, "fact-audit").unwrap();
    engine
        .complete_node_with_output(flow_id, "fact-audit", Some("next"), Some("核查通过"))
        .unwrap();
    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "ready");
    engine
        .complete_node_with_output(flow_id, "end", Some("next"), Some("全部完成"))
        .unwrap();
    assert_eq!(store.get_flow(flow_id).unwrap().status, "completed");

    // 7. 验证 events.jsonl 与 SQLite events 行数严格一致
    let events_jsonl = engine.vault().flow_dir(flow_id).join("events.jsonl");
    let jsonl_lines = fs::read_to_string(&events_jsonl)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    let db_events = store.list_events(flow_id).unwrap().len();
    assert_eq!(
        jsonl_lines, db_events,
        "events.jsonl 行数必须与 SQLite events 记录数完全一致"
    );
}

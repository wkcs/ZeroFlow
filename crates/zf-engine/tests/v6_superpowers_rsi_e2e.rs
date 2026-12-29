//! ZeroFlow v6.0 专项端到端测试：
//! 1. Superpowers 三分支收敛、未选中分支级联跳过与 quick 快车道 error 升级重激活；
//! 2. 跨会话账本、检查点、`STATE.json` / `LEDGER.md` / `RESUME.md` 物化与 `HookSessionStart` / `FlowResume` 恢复注入；
//! 3. 全过程开发档案导出、7 维度 RSI 分析、Critic/Pruner 正则化门禁、RBAC 人工把关、Playbook 增量应用与回滚。

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{
    ApprovalKind, ApprovalStatus, ApprovalVerdict, DevTraceSpan, LedgerEntryKind, RunRole,
    RunTokenClaims,
};
use zf_engine::rsi::{load_active_playbook_lessons, RsiProposeParams};
use zf_engine::{EngineIpcHandler, RegisterArtifactParams, WorkflowEngine};
use zf_host::IpcCommandHandler;
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

fn build_engine_isolated(dir: &Path, ws_id: &str) -> (WorkflowEngine, Store, PathBuf) {
    let root = repo_root();
    let ws_root = dir.join(format!("ws-{ws_id}"));
    let truth_root = dir.join("vaults");
    fs::create_dir_all(&ws_root).unwrap();
    fs::create_dir_all(&truth_root).unwrap();
    let store = Store::open(&dir.join("host_state.db")).unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        ws_id,
        format!("Workspace {ws_id}"),
        &ws_root,
        &root,
        Some(truth_root),
        store.clone(),
    )
    .unwrap();
    (engine, store, ws_root)
}

fn register_md(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    artifact_name: &str,
    content: &str,
) {
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key,
                artifact_name,
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some(content.to_string()),
        )
        .unwrap();
}

fn approve_review_artifact(
    engine: &WorkflowEngine,
    flow_id: &str,
    node_key: &str,
    artifact_key: &str,
) {
    let apr = engine
        .request_artifact_review(flow_id, node_key, artifact_key, None, None)
        .unwrap();
    engine
        .submit_approval(
            &apr.approval_id,
            ApprovalVerdict::Approve {
                summary: Some("端到端测试批准".into()),
            },
        )
        .unwrap();
}

fn triage_md(branch: &str) -> String {
    format!(
        "---\ntitle: 任务智能分诊简报\nstatus: final\n---\n# 任务智能分诊简报\n\n## 1. 用户目标（大白话复述）\n完成验证任务。\n\n## 2. 项目现状勘查事实\n仓库结构清晰。\n\n## 3. 路由结论与理由\n- 选择分支：`{branch}`\n- 关键判断依据：测试指定分支。\n\n## 4. 尚需用户确认的问题（如有）\n无。\n"
    )
}

const DESIGN_SPEC_MD: &str = "---\ntitle: 设计规格说明书\nstatus: final\n---\n# 设计规格说明书\n\n## 1. 背景意图与目标（Why & Goals）\n验证三分支收敛与升级。\n\n## 2. 非目标与反目标（Non-Goals & Anti-Goals）\n不修改无关模块。\n\n## 3. 约束与现状勘查\n兼容现有引擎。\n\n## 4. 方案对比与推荐决策（Approaches）\n| 方案 | 做法摘要 | 优势 | 代价/风险 | 结论 |\n| --- | --- | --- | --- | --- |\n| A | 固定点裁剪 | 确定可靠 | 无 | 推荐 |\n\n## 5. 架构与接口设计\n使用三态入边分类。\n\n## 6. 关键行为场景（WHEN / THEN）\n- **WHEN** 选择分支 **THEN** 未选中分支自动 Skipped。\n\n## 7. 风险与缓解措施\n无。\n\n## 8. 留待实现阶段决定的细节\n无。\n";

const IMPL_PLAN_MD: &str = "---\ntitle: 可执行实施计划\nstatus: final\n---\n# 可执行实施计划\n\n## 1. 目标与架构概要\n完成实现。\n\n## 2. 全局约束（Global Constraints）\n保持向后兼容。\n\n## 3. 重点审查盲区（Review Focus）\n- 边界输入检查。\n\n## 4. 文件与模块职责划分\n单模块修改。\n\n## 5. 并行子任务 DAG 计划（`zeroflow-plan/v1`）\n\n```zeroflow-plan\nschema: zeroflow-plan/v1\nsummary: 测试计划\ntasks:\n  - id: task-1\n    title: 实现测试模块\n    depends_on: []\n    inputs:\n      scope: \"src/**\"\n      acceptance: \"单测通过\"\n      verify_cmd: \"cargo test\"\n```\n";

const ROOT_CAUSE_MD: &str = "---\ntitle: 四阶段根因诊断报告\nstatus: final\n---\n# 四阶段根因诊断报告\n\n## 1. 现象与稳定复现步骤\n可稳定复现。\n\n## 2. 多层证据采集与数据流回溯\n已锁定根因位置。\n\n## 3. 正常参考对比与差异清单\n存在边界条件漏判。\n\n## 4. 唯一假设与最小验证结果\n验证成立。\n\n## 5. 根因结论与最小安全修复方案\n补齐边界判断。\n";

const VERIFY_FINISH_MD: &str = "---\ntitle: 整分支终审与安全交付报告\nstatus: final\n---\n# 整分支终审与安全交付报告\n\n## 1. 变更总览\n全部变更已完成。\n\n## 2. 全量新鲜验证证据\n- 静态检查命令、退出码与结果：exit 0\n- 全量测试命令、退出码与通过数：exit 0\n- 构建命令、退出码与结果：exit 0\n\n## 3. 自主裁决清单（Rulings）\n无。\n\n## 4. 延后次要项清单（Deferred Minors）\n无。\n\n## 5. 工作树与分支状态检查\n干净。\n\n## 6. 建议交付选项\n1. 合入本地目标分支\n2. 推送并创建 Pull Request\n3. 保持现状稍后处理\n";

const RETROSPECT_MD: &str = "---\ntitle: 7 维度开发复盘与 RSI 改进报告\nstatus: final\n---\n# 7 维度开发复盘与 RSI 改进报告\n\n## 1. 执行指标与开发档案引用\n已引用。\n\n## 2. 7 维度分析结果（均须附真实证据引用）\n| 维度 | 状态 | 关键发现 | 证据引用 |\n| --- | --- | --- | --- |\n| skill_adherence | ok | 良好 | flow:test |\n| plan_adherence | ok | 良好 | flow:test |\n| repeated_work | ok | 无 | flow:test |\n| stumbles_and_hooks | ok | 无 | flow:test |\n| quality_and_verification | ok | 通过 | flow:test |\n| context_efficiency | ok | 高效 | flow:test |\n| cost_and_latency | ok | 正常 | flow:test |\n\n## 3. 已提交并通过校验的 RSI 改进提案（待人类批准）\n无。\n\n## 4. 下一步建议\n保持。\n";

const REVIEW_REPORT_MD: &str = "---\ntitle: 两阶段独立代码审查报告\nstatus: final\n---\n# 两阶段独立代码审查报告\n\n## 1. 审查结论总览\n- 规格符合度（Spec Compliance）：通过\n- 代码质量（Code Quality）：Approved\n\n## 2. 亮点（Strengths）\n清晰简洁。\n\n## 3. 发现问题分级（每条须附 `file:line` 证据）\n### Critical（必须修复）\n无。\n### Important（应该修复）\n无。\n### Minor（延后记录至账本）\n无。\n\n## 4. 无法从 Diff 直接验证的项（如有）\n无。\n\n## 5. 验证命令新鲜输出\ncargo test passed (exit 0)\n";

fn run_sdd_execute_flow(engine: &WorkflowEngine, store: &Store, flow_id: &str) {
    let expanded = engine.expand_dynamic_node(flow_id, "sdd-execute").unwrap();
    assert_eq!(expanded.status, "waiting_plan_approval");
    let gate = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(&gate.approval_id, ApprovalVerdict::Approve { summary: None })
        .unwrap();

    engine.dispatch_node(flow_id, "sdd-execute/task-1").unwrap();
    engine
        .dispatch_node(flow_id, "sdd-execute/task-1/implement")
        .unwrap();
    register_md(
        engine,
        flow_id,
        "sdd-execute/task-1/implement",
        "code-changes",
        "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n+pub fn ok() {}\n",
    );
    engine
        .complete_node_with_output(flow_id, "sdd-execute/task-1/implement", Some("next"), None)
        .unwrap();
    engine
        .dispatch_node(flow_id, "sdd-execute/task-1/task-review")
        .unwrap();
    register_md(
        engine,
        flow_id,
        "sdd-execute/task-1/task-review",
        "review-report",
        REVIEW_REPORT_MD,
    );
    engine
        .complete_node_with_output(
            flow_id,
            "sdd-execute/task-1/task-review",
            Some("next"),
            None,
        )
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "sdd-execute/task-1/end", Some("next"), None)
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "sdd-execute/task-1", Some("next"), None)
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "sdd-execute/end", Some("next"), None)
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "sdd-execute", Some("next"), None)
        .unwrap();
}

fn run_bugfix_cycle_flow(engine: &WorkflowEngine, flow_id: &str) {
    engine.dispatch_node(flow_id, "bugfix-cycle").unwrap();
    engine
        .dispatch_node(flow_id, "bugfix-cycle/fix-implement")
        .unwrap();
    register_md(
        engine,
        flow_id,
        "bugfix-cycle/fix-implement",
        "fix-patch",
        "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n+if let Some(x) = v {}\n",
    );
    engine
        .complete_node_with_output(flow_id, "bugfix-cycle/fix-implement", Some("next"), None)
        .unwrap();
    engine
        .dispatch_node(flow_id, "bugfix-cycle/fix-review")
        .unwrap();
    register_md(
        engine,
        flow_id,
        "bugfix-cycle/fix-review",
        "review-report",
        REVIEW_REPORT_MD,
    );
    engine
        .complete_node_with_output(flow_id, "bugfix-cycle/fix-review", Some("next"), None)
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "bugfix-cycle/end", Some("next"), None)
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "bugfix-cycle", Some("next"), None)
        .unwrap();
}

#[tokio::test]
async fn superpowers_three_branches_convergence_and_quick_escalation_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, store, _ws_root) = build_engine_isolated(dir.path(), "sp-branch");
    let pkg_dir = repo_root().join("official-plugins/superpowers");
    let wf_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();

    // 路径 A：feature 分支 -> 未选中分支级联 skipped -> 收敛 verify-and-finish -> retrospect -> end
    let f_feat = "sp-feat-001";
    engine
        .start_flow(f_feat, &wf_yaml, serde_json::json!({ "user_request": "新增登录" }))
        .unwrap();
    engine.attach_flow_package(f_feat, &pkg_dir).unwrap();
    engine.dispatch_node(f_feat, "intake").unwrap();
    register_md(&engine, f_feat, "intake", "triage-brief", &triage_md("feature"));
    engine.complete_node_with_output(f_feat, "intake", Some("feature"), None).unwrap();

    assert_eq!(store.get_node(f_feat, "brainstorm").unwrap().status, "ready");
    assert_eq!(store.get_node(f_feat, "debug-diagnose").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_feat, "bugfix-cycle").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_feat, "quick-execute").unwrap().status, "skipped");

    engine.dispatch_node(f_feat, "brainstorm").unwrap();
    register_md(&engine, f_feat, "brainstorm", "design-spec", DESIGN_SPEC_MD);
    approve_review_artifact(&engine, f_feat, "brainstorm", "brainstorm.design-spec");
    engine.complete_node_with_output(f_feat, "brainstorm", Some("next"), None).unwrap();

    engine.dispatch_node(f_feat, "write-plan").unwrap();
    register_md(&engine, f_feat, "write-plan", "impl-plan", IMPL_PLAN_MD);
    approve_review_artifact(&engine, f_feat, "write-plan", "write-plan.impl-plan");
    engine.complete_node_with_output(f_feat, "write-plan", Some("next"), None).unwrap();

    assert_eq!(store.get_node(f_feat, "sdd-execute").unwrap().status, "ready");
    run_sdd_execute_flow(&engine, &store, f_feat);
    assert_eq!(store.get_node(f_feat, "verify-and-finish").unwrap().status, "ready");

    engine.dispatch_node(f_feat, "verify-and-finish").unwrap();
    register_md(&engine, f_feat, "verify-and-finish", "finish-report", VERIFY_FINISH_MD);
    approve_review_artifact(&engine, f_feat, "verify-and-finish", "verify-and-finish.finish-report");
    engine.complete_node_with_output(f_feat, "verify-and-finish", Some("next"), None).unwrap();

    engine.dispatch_node(f_feat, "retrospect").unwrap();
    register_md(&engine, f_feat, "retrospect", "retrospect-report", RETROSPECT_MD);
    engine.complete_node_with_output(f_feat, "retrospect", Some("next"), None).unwrap();

    assert_eq!(store.get_node(f_feat, "end").unwrap().status, "ready");
    engine.complete_node_with_output(f_feat, "end", Some("next"), None).unwrap();
    assert_eq!(store.get_flow(f_feat).unwrap().status, "completed");

    // 路径 B：bugfix 分支 -> feature/quick 级联 skipped -> bugfix-cycle 完成解锁 verify-and-finish
    let f_bug = "sp-bug-002";
    engine
        .start_flow(f_bug, &wf_yaml, serde_json::json!({ "user_request": "修复空指针" }))
        .unwrap();
    engine.attach_flow_package(f_bug, &pkg_dir).unwrap();
    engine.dispatch_node(f_bug, "intake").unwrap();
    register_md(&engine, f_bug, "intake", "triage-brief", &triage_md("bugfix"));
    engine.complete_node_with_output(f_bug, "intake", Some("bugfix"), None).unwrap();

    assert_eq!(store.get_node(f_bug, "debug-diagnose").unwrap().status, "ready");
    assert_eq!(store.get_node(f_bug, "brainstorm").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_bug, "write-plan").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_bug, "sdd-execute").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_bug, "quick-execute").unwrap().status, "skipped");

    engine.dispatch_node(f_bug, "debug-diagnose").unwrap();
    register_md(&engine, f_bug, "debug-diagnose", "root-cause", ROOT_CAUSE_MD);
    engine.complete_node_with_output(f_bug, "debug-diagnose", Some("next"), None).unwrap();
    assert_eq!(store.get_node(f_bug, "bugfix-cycle").unwrap().status, "ready");
    run_bugfix_cycle_flow(&engine, f_bug);
    assert_eq!(store.get_node(f_bug, "verify-and-finish").unwrap().status, "ready");

    // 路径 C：quick 分支遇范围膨胀走 error -> brainstorm 从 skipped 重激活为 ready，
    // 且 write-plan 与 sdd-execute 从 skipped 复位为 pending，最终正常收敛至 end
    let f_quick = "sp-quick-003";
    engine
        .start_flow(f_quick, &wf_yaml, serde_json::json!({ "user_request": "改按钮文案" }))
        .unwrap();
    engine.attach_flow_package(f_quick, &pkg_dir).unwrap();
    engine.dispatch_node(f_quick, "intake").unwrap();
    register_md(&engine, f_quick, "intake", "triage-brief", &triage_md("quick"));
    engine.complete_node_with_output(f_quick, "intake", Some("quick"), None).unwrap();

    assert_eq!(store.get_node(f_quick, "quick-execute").unwrap().status, "ready");
    assert_eq!(store.get_node(f_quick, "brainstorm").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_quick, "write-plan").unwrap().status, "skipped");
    assert_eq!(store.get_node(f_quick, "sdd-execute").unwrap().status, "skipped");

    engine.dispatch_node(f_quick, "quick-execute").unwrap();
    register_md(&engine, f_quick, "quick-execute", "quick-report", "# 发现涉及跨模块架构调整");
    register_md(&engine, f_quick, "quick-execute", "quick-changes", "--- a/x\n+++ b/x\n");
    engine.complete_node_with_output(f_quick, "quick-execute", Some("error"), None).unwrap();

    assert_eq!(store.get_node(f_quick, "brainstorm").unwrap().status, "ready");
    assert_eq!(store.get_node(f_quick, "write-plan").unwrap().status, "pending");
    assert_eq!(store.get_node(f_quick, "sdd-execute").unwrap().status, "pending");

    engine.dispatch_node(f_quick, "brainstorm").unwrap();
    register_md(&engine, f_quick, "brainstorm", "design-spec", DESIGN_SPEC_MD);
    approve_review_artifact(&engine, f_quick, "brainstorm", "brainstorm.design-spec");
    engine.complete_node_with_output(f_quick, "brainstorm", Some("next"), None).unwrap();
    assert_eq!(store.get_node(f_quick, "write-plan").unwrap().status, "ready");

    engine.dispatch_node(f_quick, "write-plan").unwrap();
    register_md(&engine, f_quick, "write-plan", "impl-plan", IMPL_PLAN_MD);
    approve_review_artifact(&engine, f_quick, "write-plan", "write-plan.impl-plan");
    engine.complete_node_with_output(f_quick, "write-plan", Some("next"), None).unwrap();
    assert_eq!(store.get_node(f_quick, "sdd-execute").unwrap().status, "ready");
    run_sdd_execute_flow(&engine, &store, f_quick);
    assert_eq!(store.get_node(f_quick, "verify-and-finish").unwrap().status, "ready");

    engine.dispatch_node(f_quick, "verify-and-finish").unwrap();
    register_md(&engine, f_quick, "verify-and-finish", "finish-report", VERIFY_FINISH_MD);
    approve_review_artifact(&engine, f_quick, "verify-and-finish", "verify-and-finish.finish-report");
    engine.complete_node_with_output(f_quick, "verify-and-finish", Some("next"), None).unwrap();

    engine.dispatch_node(f_quick, "retrospect").unwrap();
    register_md(&engine, f_quick, "retrospect", "retrospect-report", RETROSPECT_MD);
    engine.complete_node_with_output(f_quick, "retrospect", Some("next"), None).unwrap();
    engine.complete_node_with_output(f_quick, "end", Some("next"), None).unwrap();
    assert_eq!(store.get_flow(f_quick).unwrap().status, "completed");
}

#[tokio::test]
async fn cross_session_checkpoint_ledger_and_resume_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, _store, _ws_root) = build_engine_isolated(dir.path(), "sp-resume");
    let pkg_dir = repo_root().join("official-plugins/superpowers");
    let wf_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "resume-flow-001";

    engine
        .start_flow(flow_id, &wf_yaml, serde_json::json!({ "user_request": "跨会话恢复验证" }))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();
    engine.dispatch_node(flow_id, "intake").unwrap();
    register_md(&engine, flow_id, "intake", "triage-brief", &triage_md("feature"));
    engine.complete_node_with_output(flow_id, "intake", Some("feature"), None).unwrap();

    // 写入结构化裁决、延后次要项与显式检查点
    engine
        .add_ledger_entry(
            flow_id,
            Some("intake"),
            LedgerEntryKind::Ruling,
            "orchestrator",
            "采用三分支固定点路由",
            Some("避免汇聚节点死锁"),
            Some("node:intake"),
        )
        .unwrap();
    engine
        .add_ledger_entry(
            flow_id,
            Some("brainstorm"),
            LedgerEntryKind::DeferredMinor,
            "reviewer",
            "注释措辞可进一步精炼",
            None,
            None,
        )
        .unwrap();
    let cp = engine
        .create_context_checkpoint(
            flow_id,
            Some("brainstorm"),
            "manual_handoff",
            Some("分诊已完成，准备进入头脑风暴"),
            Some("继续运行 brainstorm 节点"),
        )
        .unwrap();
    assert!(!cp.checkpoint_id.is_empty());

    // 校验 STATE.json / LEDGER.md / RESUME.md 受管物化文件存在且内容完整
    let flow_dir = engine.vault().flow_dir(flow_id);
    let state_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(flow_dir.join("STATE.json")).unwrap()).unwrap();
    assert_eq!(state_json["schema"], "zeroflow-state/v1");
    let ledger_md = fs::read_to_string(flow_dir.join("LEDGER.md")).unwrap();
    assert!(ledger_md.contains("采用三分支固定点路由"));
    assert!(ledger_md.contains("注释措辞可进一步精炼"));
    let resume_md = fs::read_to_string(flow_dir.join("RESUME.md")).unwrap();
    assert!(resume_md.contains("brainstorm"));

    // 校验 build_resume_bundle
    let bundle = engine.build_resume_bundle(flow_id, None).unwrap();
    let done_list = bundle["completed_nodes_do_not_rerun"].as_array().unwrap();
    assert!(done_list.iter().any(|v| v.as_str() == Some("intake")));
    assert_eq!(
        bundle["next_recommended_action"]["target_node"].as_str(),
        Some("brainstorm")
    );

    // 校验 IPC 网关：HookSessionStart(compact) / FlowResume / Context
    let handler = EngineIpcHandler { engine };
    let claims = RunTokenClaims {
        token_id: "tok-resume".into(),
        role: RunRole::Executor,
        workspace_id: "sp-resume".into(),
        flow_id: flow_id.into(),
        node_key: Some("brainstorm".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };

    match handler
        .handle(
            &claims,
            IpcCommand::HookPreCompact {
                trigger: Some("auto".into()),
                custom_instructions: Some("保留分诊与设计进度".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert!(
                data["checkpoint_id"].as_str().is_some_and(|s| !s.is_empty()),
                "HookPreCompact 应自动创建检查点"
            );
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("PreCompact"));
            assert!(text.contains("intake"));
        }
        other => panic!("unexpected HookPreCompact response: {other:?}"),
    }

    match handler
        .handle(
            &claims,
            IpcCommand::HookSessionStart {
                source: Some("compact".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("<EXTREMELY_IMPORTANT>"), "compact 恢复应使用强纪律标签包裹");
            assert!(text.contains("using-superpowers"), "superpowers 流程压缩后应重申触发纪律");
            assert!(text.contains("intake"), "SessionStart 应包含已完成节点清单");
            assert!(text.contains("采用三分支固定点路由"), "SessionStart 应包含最近裁决");
            assert!(text.contains("brainstorm"), "SessionStart 应包含下一步建议");
        }
        other => panic!("unexpected HookSessionStart response: {other:?}"),
    }

    match handler
        .handle(&claims, IpcCommand::FlowResume { node_key: None })
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["next_recommended_action"]["target_node"], "brainstorm");
        }
        other => panic!("unexpected FlowResume response: {other:?}"),
    }

    match handler
        .handle(
            &claims,
            IpcCommand::Context {
                target: None,
                include_templates: false,
                template: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert!(data.get("completed_nodes_do_not_rerun").is_some());
            assert!(data.get("recent_rulings").is_some());
            assert!(data.get("next_recommended_action").is_some());
        }
        other => panic!("unexpected Context response: {other:?}"),
    }
}

#[tokio::test]
async fn development_journal_and_rsi_closed_loop_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, _store, _ws_root) = build_engine_isolated(dir.path(), "sp-rsi");
    let pkg_dir = repo_root().join("official-plugins/superpowers");
    let wf_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "rsi-flow-001";

    engine
        .start_flow(flow_id, &wf_yaml, serde_json::json!({ "user_request": "RSI 闭环验证" }))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();
    engine.dispatch_node(flow_id, "intake").unwrap();

    // 1. 记录多类型追踪 Span（agent_turn / tool_call 错误 / hook_decision 拦截）
    let now = Utc::now().to_rfc3339();
    for (id, kind, name, status, err) in [
        ("sp-turn-1", "agent_turn", "executor:intake", "ok", None),
        (
            "sp-tool-err-1",
            "tool_call",
            "Bash",
            "error",
            Some("cargo test failed: missing fixture".to_string()),
        ),
        (
            "sp-hook-blk-1",
            "hook_decision",
            "pre-tool",
            "blocked",
            Some("禁止直接读取 .env 文件".to_string()),
        ),
    ] {
        engine
            .record_dev_trace_span(&DevTraceSpan {
                span_id: id.into(),
                flow_id: flow_id.into(),
                node_key: Some("intake".into()),
                agent_run_id: Some("run-1".into()),
                attempt: 1,
                span_kind: kind.into(),
                name: name.into(),
                status: status.into(),
                runtime_id: Some("codex".into()),
                model_id: Some("gpt-5-codex".into()),
                prompt_hash: Some("hash-abc".into()),
                skills: vec!["using-superpowers".into()],
                duration_ms: 1200,
                input_tokens: 800,
                output_tokens: 200,
                estimated_cost_usd: 0.01,
                input_summary: Some("测试输入".into()),
                output_summary: Some("测试输出".into()),
                error_message: err,
                evidence_json: serde_json::json!({}),
                started_at: now.clone(),
                ended_at: now.clone(),
                ..Default::default()
            })
            .unwrap();
    }

    // 2. 导出完整开发档案并核验落盘文件
    let exported = engine.export_development_journal(flow_id, None).unwrap();
    let journal_dir = engine.vault().flow_dir(flow_id).join("journal");
    assert!(journal_dir.join("DEVELOPMENT_JOURNAL.md").is_file());
    assert!(journal_dir.join("summary.json").is_file());
    assert!(journal_dir.join("trajectory.jsonl").is_file());
    assert!(exported.get("journal_md_path").is_some() || exported.is_object());

    // 3. 运行 7 维度 RSI 确定性分析
    let analysis = engine.run_rsi_analysis(flow_id, true).unwrap();
    let dims = analysis["dimensions"].as_object().unwrap();
    assert_eq!(dims.len(), 7);
    for key in [
        "skill_adherence",
        "plan_adherence",
        "repeated_work",
        "stumbles_and_hooks",
        "quality_and_verification",
        "context_efficiency",
        "cost_and_latency",
    ] {
        assert!(dims.contains_key(key), "缺少分析维度 {key}");
    }

    // 4. propose_rsi 必须拦截空证据引用
    assert!(engine
        .propose_rsi(RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "memory_playbook".into(),
            target_ref: "intake,using-superpowers".into(),
            root_cause: "missing_guardrail".into(),
            title: "无证据提案".into(),
            diagnosis: "应该被拒绝".into(),
            proposed_patch: "每当运行测试前先检查 fixture 路径".into(),
            expected_gain: "减少报错".into(),
            regression_risk: None,
            evidence_citations: vec![],
            parent_proposal_id: None,
        })
        .is_err());

    // 5. 提交带真实证据引用的提案并验证 Critic/Pruner 门禁通过
    let prop = engine
        .propose_rsi(RsiProposeParams {
            flow_id: flow_id.into(),
            dimension: "stumbles_and_hooks".into(),
            patch_target: "memory_playbook".into(),
            target_ref: "intake,using-superpowers".into(),
            root_cause: "missing_guardrail".into(),
            title: "测试前校验 fixture 路径并避免直读密钥".into(),
            diagnosis: "工具调用出现 fixture 缺失且 Hook 拦截 .env 直读".into(),
            proposed_patch: "每当执行集成测试或环境探测前，先确认夹具路径存在且仅读取 .env.example 模板。".into(),
            expected_gain: "减少因路径与密钥误读导致的无谓返工".into(),
            regression_risk: Some("低风险".into()),
            evidence_citations: vec!["span:sp-tool-err-1".into(), "span:sp-hook-blk-1".into()],
            parent_proposal_id: None,
        })
        .unwrap();
    let verified = engine.verify_rsi_proposal(&prop.proposal_id).unwrap();
    assert_eq!(verified.critic_verdict, "pass");
    assert_eq!(verified.eval_status, "verified");
    assert_eq!(verified.status, "verified");

    // 6. RBAC 校验：非 RunRole::Human 严禁执行 RsiTransition(approve / apply / rollback)
    let exec_claims = RunTokenClaims {
        token_id: "tok-exec".into(),
        role: RunRole::Executor,
        workspace_id: "sp-rsi".into(),
        flow_id: flow_id.into(),
        node_key: Some("intake".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    let orch_claims = RunTokenClaims {
        token_id: "tok-orch".into(),
        role: RunRole::Orchestrator,
        ..exec_claims.clone()
    };
    for act in ["approve", "apply", "rollback"] {
        let cmd = IpcCommand::RsiTransition {
            proposal_id: prop.proposal_id.clone(),
            action: act.into(),
            reason: None,
        };
        assert!(
            zf_contracts::ipc::check_rbac(&exec_claims, &cmd).is_err(),
            "Executor 不应允许执行 {act}"
        );
        assert!(
            zf_contracts::ipc::check_rbac(&orch_claims, &cmd).is_err(),
            "Orchestrator 不应允许执行 {act}"
        );
    }

    // 7. 人类审批 -> 应用（写入 playbook.json 与 PLAYBOOK.md）-> 检索 -> 回滚
    let approved = engine
        .transition_rsi_proposal(&prop.proposal_id, "approve", None, "human")
        .unwrap();
    assert_eq!(approved.status, "approved");

    let applied = engine
        .transition_rsi_proposal(&prop.proposal_id, "apply", None, "human")
        .unwrap();
    assert_eq!(applied.status, "applied");
    let rsi_dir = engine.rsi_dir();
    assert!(rsi_dir.join("playbook.json").is_file());
    assert!(rsi_dir.join("PLAYBOOK.md").is_file());

    let lessons = load_active_playbook_lessons(&rsi_dir, &["intake".into()], 5, 1500);
    assert!(
        lessons.iter().any(|l| l.proposal_id == prop.proposal_id),
        "应用后应能按 tag 检索到新沉淀的 Playbook 经验"
    );

    let rolled = engine
        .transition_rsi_proposal(&prop.proposal_id, "rollback", Some("测试回滚"), "human")
        .unwrap();
    assert_eq!(rolled.status, "rolled_back");
    let lessons_after = load_active_playbook_lessons(&rsi_dir, &["intake".into()], 5, 1500);
    assert!(
        !lessons_after.iter().any(|l| l.proposal_id == prop.proposal_id),
        "回滚后该经验应已移除"
    );
}

#[tokio::test]
async fn generic_workflow_session_reminders_and_forbidden_write_paths_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, _store, ws_root) = build_engine_isolated(dir.path(), "generic-gov");

    let custom_yaml = r#"
schema: zeroflow/v1
id: custom-team-flow
name: 通用团队交付流
version: 1.0.0
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/scratch
    - .team-cache
session_reminders:
  - title: 全局工程纪律
    when: always
    content: "所有中间草稿禁止落盘至 docs/scratch。"
  - title: 仅压缩恢复核对
    when: recovery_only
    roles: [executor]
    content: "压缩后务必先查 git status。"
  - title: 设计节点专属提醒
    when: always
    roles: [executor]
    nodes: [design]
    content: "先澄清再出方案。"
  - title: 哨兵节点名防误配
    when: always
    nodes: [_orchestrator]
    content: "未绑定节点时绝不应触发。"
nodes:
  - id: design
    order: 1
    name: 架构设计
    kind: task
  - id: build
    order: 2
    name: 编码构建
    kind: task
    depends_on: [design]
"#;
    let flow_id = "generic-gov-001";
    engine
        .create_flow(flow_id, custom_yaml, serde_json::json!({}))
        .unwrap();

    let handler = EngineIpcHandler { engine };
    let design_claims = RunTokenClaims {
        token_id: "tok-design".into(),
        role: RunRole::Executor,
        workspace_id: "generic-gov".into(),
        flow_id: flow_id.into(),
        node_key: Some("design".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };

    // 1. startup 下仅触发 always 且命中 design 节点；recovery_only 与无关哨兵节点不触发
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookSessionStart {
                source: Some("startup".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(text.contains("设计节点专属提醒"));
            assert!(!text.contains("仅压缩恢复核对"));
            assert!(!text.contains("哨兵节点名防误配"));
            assert!(!text.contains("using-superpowers"));
        }
        other => panic!("unexpected startup response: {other:?}"),
    }

    // 2. compact 下在 build 节点触发 always + recovery_only，但不触发 design 专属提醒
    let mut build_claims = design_claims.clone();
    build_claims.node_key = Some("build".into());
    match handler
        .handle(
            &build_claims,
            IpcCommand::HookSessionStart {
                source: Some("compact".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(text.contains("仅压缩恢复核对"));
            assert!(!text.contains("设计节点专属提醒"));
        }
        other => panic!("unexpected compact response: {other:?}"),
    }

    // 2a. Orchestrator 角色在 compact 下应被 roles: [executor] 拦截，不注入 `仅压缩恢复核对`
    let mut orch_compact_claims = design_claims.clone();
    orch_compact_claims.role = RunRole::Orchestrator;
    orch_compact_claims.node_key = Some("build".into());
    match handler
        .handle(
            &orch_compact_claims,
            IpcCommand::HookSessionStart {
                source: Some("compact".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(!text.contains("仅压缩恢复核对"));
            assert!(!text.contains("设计节点专属提醒"));
        }
        other => panic!("unexpected orchestrator compact response: {other:?}"),
    }

    // 2b. 子工作流路径 `subflow/design` 应通过 node_tail 末段匹配命中 `nodes: [design]`
    let mut nested_design_claims = design_claims.clone();
    nested_design_claims.node_key = Some("subflow/design".into());
    match handler
        .handle(
            &nested_design_claims,
            IpcCommand::HookSessionStart {
                source: Some("startup".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(text.contains("设计节点专属提醒"));
            assert!(!text.contains("仅压缩恢复核对"));
        }
        other => panic!("unexpected nested design startup response: {other:?}"),
    }

    // 2c. node_key 为 None 或空串时，非空 rem.nodes 绝不能被意外匹配
    for bad_node in [None, Some(String::new()), Some("   ".to_string())] {
        let mut orch_claims = design_claims.clone();
        orch_claims.role = RunRole::Orchestrator;
        orch_claims.node_key = bad_node;
        match handler
            .handle(
                &orch_claims,
                IpcCommand::HookSessionStart {
                    source: Some("startup".into()),
                },
            )
            .await
        {
            IpcResponse::Ok { data } => {
                let text = data["additional_context"].as_str().unwrap();
                assert!(text.contains("全局工程纪律"));
                assert!(!text.contains("设计节点专属提醒"));
                assert!(!text.contains("哨兵节点名防误配"));
            }
            other => panic!("unexpected orchestrator startup response: {other:?}"),
        }
    }

    // 3. PreToolUse 拦截工作流声明的 forbidden_write_paths（含相对路径、工作区绝对路径、Shell 写），放行正常业务路径
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: r#"{"file_path":"docs/scratch/temp.md","content":"x"}"#.into(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "deny");
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected pre-tool deny response: {other:?}"),
    }
    let abs_forbidden = ws_root.join("docs/scratch/abs.md");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": abs_forbidden.display().to_string(),
                    "content": "x"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "deny");
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected abs pre-tool deny response: {other:?}"),
    }
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"echo x > .team-cache/tmp.txt"}"#.into(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "deny");
            assert!(data["reason"].as_str().unwrap().contains(".team-cache"));
        }
        other => panic!("unexpected shell pre-tool deny response: {other:?}"),
    }
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: r#"{"file_path":"docs/scratchpad.md","content":"ok"}"#.into(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected pre-tool allow response: {other:?}"),
    }

    // 3b. 隔离 Worktree 场景：绝对路径写入 <wt_dir>/<forbidden_prefix>（Write & Shell）须拦截，
    //     前缀边界、<wt_dir>/src/main.rs 与 $ZF_STAGE_DIR 须放行，且祖先含 `.zeroflow/worktrees/` 时第二次评估不误伤
    let wt_dir = dir.path().join("wt-isolated-design");
    fs::create_dir_all(&wt_dir).unwrap();
    handler
        .engine
        .set_node_worktree_dir(flow_id, "design", wt_dir.clone());

    let wt_forbidden = wt_dir.join("docs/scratch/temp.md");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": wt_forbidden.display().to_string(),
                    "content": "x"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(
                data["decision"], "deny",
                "隔离 Worktree 下绝对路径写入 docs/scratch 应被拦截"
            );
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected wt write deny response: {other:?}"),
    }

    let wt_shell_forbidden = wt_dir.join("docs/scratch/a.md");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: serde_json::json!({
                    "command": format!("echo x > \"{}\"", wt_shell_forbidden.display())
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(
                data["decision"], "deny",
                "隔离 Worktree 下 Shell 重定向写入 docs/scratch 应被拦截"
            );
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected wt shell deny response: {other:?}"),
    }

    // 子工作流子节点继承父节点隔离 Worktree 时同样拦截绝对路径写入
    let mut nested_wt_claims = design_claims.clone();
    nested_wt_claims.node_key = Some("design/sub-task".into());
    match handler
        .handle(
            &nested_wt_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": wt_forbidden.display().to_string(),
                    "content": "x"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "deny");
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected nested wt deny response: {other:?}"),
    }

    // Worktree 下常规源码文件与前缀边界（docs/scratchpad.md）放行
    let wt_src_ok = wt_dir.join("src/main.rs");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": wt_src_ok.display().to_string(),
                    "content": "fn main() {}"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected wt src allow response: {other:?}"),
    }
    let wt_boundary_ok = wt_dir.join("docs/scratchpad.md");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": wt_boundary_ok.display().to_string(),
                    "content": "ok"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected wt boundary allow response: {other:?}"),
    }

    // $ZF_STAGE_DIR/docs/scratch/temp.md（字面变量与外部绝对暂存路径）均正常放行
    let stage_dir = dir.path().join("zf-stage-tmp");
    fs::create_dir_all(&stage_dir).unwrap();
    let stage_file = stage_dir.join("docs/scratch/temp.md");
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: serde_json::json!({
                    "file_path": stage_file.display().to_string(),
                    "content": "stage ok"
                })
                .to_string(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected stage dir write allow response: {other:?}"),
    }
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"echo ok > \"$ZF_STAGE_DIR/docs/scratch/temp.md\""}"#
                    .into(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected stage dir shell allow response: {other:?}"),
    }

    // 当 worktree 位于含 `.zeroflow/worktrees/...` 的祖先路径下时，第二次评估仅检查 forbidden_write_paths，
    // 不会因 worktree 祖先含 `.zeroflow` 而误触发 `readonly_zeroflow` 拦截正常业务文件写入
    let zf_ancestor_wt = dir.path().join(".zeroflow/worktrees/wt-build");
    fs::create_dir_all(&zf_ancestor_wt).unwrap();
    handler
        .engine
        .set_node_worktree_dir(flow_id, "build", zf_ancestor_wt.clone());
    match handler
        .handle(
            &build_claims,
            IpcCommand::HookPreTool {
                tool_name: "Write".into(),
                arguments_json: r#"{"file_path":"src/main.rs","content":"fn main() {}"}"#.into(),
                call_id: None,
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(
                data["decision"], "allow",
                "worktree 位于 .zeroflow/worktrees/ 下时，第二次评估不应误触发 readonly_zeroflow"
            );
        }
        other => panic!("unexpected zf-ancestor wt allow response: {other:?}"),
    }

    // 4. 验证官方 superpowers 工作流声明式迁回：brainstorm 门禁仅在 brainstorm 注入，且禁止向 docs/superpowers 与 .superpowers 写入
    let pkg_dir = repo_root().join("official-plugins/superpowers");
    let sp_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let sp_flow_id = "sp-declarative-gov-001";
    handler
        .engine
        .create_flow(
            sp_flow_id,
            &sp_yaml,
            serde_json::json!({ "user_request": "新增审批功能" }),
        )
        .unwrap();
    let sp_brainstorm_claims = RunTokenClaims {
        token_id: "tok-sp-bs".into(),
        role: RunRole::Executor,
        workspace_id: "generic-gov".into(),
        flow_id: sp_flow_id.into(),
        node_key: Some("brainstorm".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };
    match handler
        .handle(
            &sp_brainstorm_claims,
            IpcCommand::HookSessionStart {
                source: Some("startup".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("Superpowers 技能加载纪律（using-superpowers"));
            assert!(text.contains("角色边界纪律"), "startup 应向执行节点注入角色边界提醒");
            assert!(text.contains("头脑风暴强交互门禁（brainstorm）"));
        }
        other => panic!("unexpected superpowers brainstorm startup response: {other:?}"),
    }
    let mut sp_intake_claims = sp_brainstorm_claims.clone();
    sp_intake_claims.node_key = Some("intake".into());
    match handler
        .handle(
            &sp_intake_claims,
            IpcCommand::HookSessionStart {
                source: Some("startup".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("Superpowers 技能加载纪律（using-superpowers"));
            assert!(text.contains("角色边界纪律"), "startup 应向执行节点注入角色边界提醒");
            assert!(!text.contains("头脑风暴强交互门禁（brainstorm）"));
        }
        other => panic!("unexpected superpowers intake startup response: {other:?}"),
    }
    for forbidden_file in ["docs/superpowers/specs/design.md", ".superpowers/brainstorm/a.html"] {
        match handler
            .handle(
                &sp_brainstorm_claims,
                IpcCommand::HookPreTool {
                    tool_name: "Write".into(),
                    arguments_json: serde_json::json!({
                        "file_path": forbidden_file,
                        "content": "x"
                    })
                    .to_string(),
                    call_id: None,
                },
            )
            .await
        {
            IpcResponse::Ok { data } => {
                assert_eq!(data["decision"], "deny", "应拦截写入 {forbidden_file}");
            }
            other => panic!("unexpected superpowers pre-tool deny response: {other:?}"),
        }
    }
}

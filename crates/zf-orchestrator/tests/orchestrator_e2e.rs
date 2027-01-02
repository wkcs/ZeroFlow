use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost};
use zf_orchestrator::{OrchestratorError, OrchestratorService, WatchdogError};
use zf_store::Store;

mod stub_runtime;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

async fn boot_test_host(zpf_dir: &std::path::Path, ws_dir: &std::path::Path) -> Arc<ZeroFlowZpfHost> {
    let market_dir = zpf_dir.join("market");
    Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(
            zpf_dir,
            ws_dir,
            &market_dir,
            &[("zf.test.stub", &stub_runtime::PLUGIN)],
        )
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn orchestrator_runs_stub_runtime_end_to_end_without_watchdog_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new("ws-orch", "Orch", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: orch-demo
name: 双核编排测试流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
  skills: [zf-core]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: zf.core/worker
    artifacts:
      - name: prd
        type: markdown
        template: crates/zf-orchestrator/tests/fixtures/feature-delivery/templates/prd.md
        path: review/prd.md
"#;
    let flow_id = "flow-orch-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("orch-e2e");
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        "ws-orch",
    );

    // 1. 编排对话测试
    let reply = orch
        .chat_with_orchestrator(flow_id, "/status")
        .await
        .unwrap();
    assert!(reply.content.contains("clarify"));
    assert_eq!(
        store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        2
    );

    // 2. 无看门狗超时：即使长时间无有效语义事件也不得被强制中止
    let mut node_rec = store.get_node(flow_id, "clarify").unwrap();
    node_rec.status = "ready".into();
    store.upsert_node(&node_rec).unwrap();

    let stall_res = tokio::time::timeout(
        Duration::from_millis(250),
        orch.execute_node_with_runtime(flow_id, "clarify", "[SIM:STALL]", Some("stub")),
    )
    .await;
    assert!(
        stall_res.is_err(),
        "看门狗超时已移除：[SIM:STALL] 不得在 250ms 内自行返回错误"
    );

    // 3. 完整成功执行：Runtime 通过真实本地 IPC 登记 PRD 并完成节点
    let mut node_rec2 = store.get_node(flow_id, "clarify").unwrap();
    node_rec2.status = "ready".into();
    store.upsert_node(&node_rec2).unwrap();

    let draft = dir.path().join("prd_draft.md");
    fs::write(
        &draft,
        "---\ntitle: 编排闭环\nstatus: final\n---\n# 编排闭环\n## 1. 背景与目标\n目标\n## 2. 需求范围\n范围\n## 3. 验收标准\n通过\n",
    )
    .unwrap();
    let prompt = format!("[SIM:REGISTER:prd:{}]\n请输出澄清文档", draft.display());
    let ok_out = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            &prompt,
            Some("stub"),
        )
        .await
        .unwrap();
    assert!(ok_out.session_id.is_some());
    assert_eq!(ok_out.input_tokens, 120);
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "ready");
    engine.complete_node(flow_id, "end").unwrap();
    assert_eq!(store.get_flow(flow_id).unwrap().status, "completed");

    // 校验 subagent 只读对话与工具事件已落库供 UI 查看
    let sub_logs = store
        .list_transcript_items(flow_id, Some("subagent"), Some("clarify"))
        .unwrap();
    assert!(sub_logs.iter().any(|l| l.role == "tool_call"));
    assert!(sub_logs.iter().any(|l| l.role == "assistant"));

    // 校验 Phase 3A 能力强校验：stub 运行时声明 rewind=none，退回入口必须诚实拒绝且绝不伪造删除本地历史
    let orch_logs = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_logs.len(), 2);
    let revert_res = orch
        .revert_orchestrator_turn(flow_id, orch_logs[0].id)
        .await;
    assert!(
        revert_res.is_err(),
        "stub 运行时 rewind=none 时必须拒绝回退，不得降级为假删除"
    );
    assert_eq!(
        store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        2
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

async fn wait_until<F>(desc: &str, mut cond: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    panic!("等待条件超时: {desc}");
}

/// 全链路验证：
/// 1. 异步节点派发（立即返回 run_id 与详细派发谱系记录）；
/// 2. 节点未主动发消息退出时，ZeroFlow 自动发送完成结果并按会话唤醒编排 Agent；
/// 3. 通用 `zf agent send`（指定会话 ID）唤醒同一节点会话，且节点主动发消息后抑制 ZeroFlow 重复发送；
/// 4. 子工作流专属编排 Agent 的三层派发谱系与 RBAC 作用域隔离；
/// 5. 评审 (`review_gate` / `ReviewSubmit`) 与提问 (`Ask`) 阻塞直到人类审批完成后返回；
/// 6. 结束打包归档 `.tar.zst` 并在 `RESUME.md` 中完整保留 Agent 会话登记表。
#[tokio::test]
async fn full_async_dispatch_agent_messaging_blocking_review_and_archive_e2e() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{
        ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, QuestionField,
        QuestionFieldType, RunRole, RunTokenClaims,
    };
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new("ws-hier", "Hier", dir.path(), &root, store.clone()).unwrap();

    let hotfix_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/hotfix-triage");
    let raw_hotfix = fs::read_to_string(hotfix_pkg_dir.join("workflow.zf.yaml"))
        .expect("read hotfix-triage workflow.zf.yaml");
    let hotfix_stub_yaml = raw_hotfix.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );

    let flow_id = "flow-hotfix-async";
    engine
        .start_flow(flow_id, &hotfix_stub_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &hotfix_pkg_dir).unwrap();

    let zpf_dir = dir.path().join("zpf_hier");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("hier-async-e2e");

    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-hier",
    );
    let ipc_handler = Arc::new(OrchestratorIpcHandler::new(orch.clone()));
    let mut ipc_srv = start_ipc_server(endpoint.clone(), signer.clone(), ipc_handler)
        .await
        .unwrap();

    // 初始化顶层编排 Agent 会话（建立 run_id 与 vendor_session_id）
    let root_sess = orch
        .ensure_root_orchestrator_session(
            flow_id,
            "stub",
            Some("stub/v1"),
            Some("builtins/agents/orchestrator.md"),
        )
        .unwrap();
    let root_run_id = root_sess.run_id.clone();

    let root_orch_token = signer
        .sign(&RunTokenClaims {
            token_id: "tok-root-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-hier".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some(root_run_id.clone()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    let call_with = |tok: String, cmd: IpcCommand| {
        let ep = endpoint.clone();
        async move {
            send_ipc_request(&ep, &IpcEnvelope { token: tok, command: cmd })
                .await
                .unwrap()
        }
    };

    // =========================================================================
    // 1. 总编排通过 zf flow init 初始化状态并写入用户原始请求至 README.md
    // =========================================================================
    let user_req = "修复登录接口在空密码提交时触发 500 空指针异常的紧急缺陷";
    let init_resp = call_with(
        root_orch_token.clone(),
        IpcCommand::FlowInit {
            request: user_req.into(),
            inputs_json: Some(serde_json::json!({ "target_branch": "release/2.1" })),
            summary: Some("总编排已登记缺陷修复任务".into()),
        },
    )
    .await;
    assert!(matches!(init_resp, IpcResponse::Ok { .. }));
    assert_eq!(store.get_node(flow_id, "start").unwrap().status, "completed");

    // =========================================================================
    // 2. 异步派发 repro（不登记交付件也不主动发消息）-> 立即返回 -> ZeroFlow 自动通知并唤醒总编排
    // =========================================================================
    let repro_dispatch = call_with(
        root_orch_token.clone(),
        IpcCommand::DispatchRun {
            target: "repro".into(),
            brief: "先初步排查，暂不登记 root-cause 且不主动发消息直接退出".into(),
        },
    )
    .await;
    let repro_run_id = match repro_dispatch {
        IpcResponse::Ok { data } => {
            assert_eq!(data["async"], true);
            assert_eq!(data["dispatched_by_run_id"], root_run_id);
            assert_eq!(data["dispatched_by_node_key"], "_orchestrator");
            data["run_id"].as_str().unwrap().to_string()
        }
        other => panic!("Async DispatchRun repro failed: {other:?}"),
    };

    // v5：repro 未调用 zf node finish 便静默退出 -> 先触发 3 次 auto_finish_nudge，仍未收口则以 incomplete_exit 上报总编排（绝不伪装 auto_completion）
    wait_until("repro incomplete_exit delivered to root orchestrator", || {
        let msgs = store
            .list_agent_messages(flow_id, Some(&repro_run_id))
            .unwrap_or_default();
        msgs.iter().any(|m| {
            m.kind == "incomplete_exit"
                && m.to_run_id == root_run_id
                && m.delivery_status == "delivered_resumed"
        })
    })
    .await;

    let repro_sess_after_first = store.get_agent_session(&repro_run_id).unwrap();
    let repro_vendor_sid_1 = repro_sess_after_first
        .vendor_session_id
        .clone()
        .expect("repro must bind vendor_session_id");
    assert_eq!(repro_sess_after_first.status, "incomplete_exit");
    assert_eq!(repro_sess_after_first.dispatched_by_run_id.as_deref(), Some(root_run_id.as_str()));
    assert!(repro_sess_after_first.parent_notified);
    let nudge_count_first = store
        .list_agent_messages(flow_id, Some(&repro_run_id))
        .unwrap()
        .iter()
        .filter(|m| m.kind == "auto_finish_nudge")
        .count();
    assert_eq!(nudge_count_first, 3, "静默退出必须先触发恰好 3 次 auto_finish_nudge");

    // 验证总编排对话记录中已收到未收口退出通知（incomplete_exit）并产生唤醒后的助手回复
    let orch_transcripts = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(orch_transcripts.iter().any(|t| {
        t.role == "system" && t.content.contains("repro") && t.content.contains("incomplete_exit")
    }));
    assert!(orch_transcripts.iter().any(|t| t.role == "assistant"));

    // =========================================================================
    // 3. 通用 zf agent send（指定 repro 会话 ID）唤醒同一会话 ->
    //    repro 登记交付件并主动调用 zf agent send 给 $PARENT -> 抑制 ZeroFlow 重复自动发送！
    // =========================================================================
    let root_cause_draft = dir.path().join("root-cause.md");
    fs::write(
        &root_cause_draft,
        "---\ntitle: 登录空密码 500 根因诊断\nseverity: high\nreproducible: true\n---\n\
         # 登录空密码 500 根因诊断\n\n\
         ## 1. 问题现象与复现步骤\n提交空密码字符串直接触发 panic。\n\n\
         ## 2. 根因分析与证据链\n`auth::verify` 未判空直接索引首字节。\n\n\
         ## 3. 影响范围与最小修复方案\n增加空密码前置校验与失败回归测试。\n",
    )
    .unwrap();

    let send_to_repro = call_with(
        root_orch_token.clone(),
        IpcCommand::AgentSend {
            to_session: repro_run_id.clone(),
            message: format!(
                "[SIM:REGISTER:root-cause:{}]\n[SIM:AGENT_SEND:$PARENT:next:已补齐 root-cause 交付件并主动回报]",
                root_cause_draft.display()
            ),
            output: None,
            artifacts: Vec::new(),
            metadata: serde_json::json!({ "reason": "missing_deliverable" }),
        },
    )
    .await;
    assert!(matches!(send_to_repro, IpcResponse::Ok { .. }));

    // 等待 repro 主动发给 root_run_id 的 agent_message 被送达并唤醒总编排
    wait_until("repro proactive agent_message delivered to root orchestrator", || {
        let msgs = store
            .list_agent_messages(flow_id, Some(&repro_run_id))
            .unwrap_or_default();
        let proactive_done = msgs.iter().any(|m| {
            m.kind == "agent_message"
                && m.from_run_id.as_deref() == Some(repro_run_id.as_str())
                && m.to_run_id == root_run_id
                && m.delivery_status == "delivered_resumed"
        });
        let sess_done = store
            .get_agent_session(&repro_run_id)
            .is_ok_and(|s| s.status == "completed");
        proactive_done && sess_done
    })
    .await;

    // 稍作等待确认节点退出后 ZeroFlow 绝不会重复补发第二条 auto_completion！
    tokio::time::sleep(Duration::from_millis(80)).await;
    let repro_sess_after_second = store.get_agent_session(&repro_run_id).unwrap();
    assert_eq!(
        repro_sess_after_second.vendor_session_id.as_deref(),
        Some(repro_vendor_sid_1.as_str()),
        "必须唤醒完全相同的节点会话 ID"
    );
    let repro_msgs = store
        .list_agent_messages(flow_id, Some(&repro_run_id))
        .unwrap();
    let incomplete_count = repro_msgs
        .iter()
        .filter(|m| m.kind == "incomplete_exit" && m.from_run_id.as_deref() == Some(repro_run_id.as_str()))
        .count();
    let proactive_count = repro_msgs
        .iter()
        .filter(|m| {
            m.kind == "agent_message"
                && m.from_run_id.as_deref() == Some(repro_run_id.as_str())
                && m.to_run_id == root_run_id
        })
        .count();
    assert_eq!(incomplete_count, 1, "第二轮节点主动发消息后，ZeroFlow 不应重复发送 incomplete_exit");
    assert_eq!(proactive_count, 1, "应恰好有 1 条节点主动发送给编排的 agent_message");

    // 校验 repro 交付件齐全并提交完成，解锁 fix-cycle
    let complete_repro = call_with(
        root_orch_token.clone(),
        IpcCommand::NodeComplete {
            target: "repro".into(),
            output: "next".into(),
            summary: Some("根因报告齐全，路由至 fix-cycle".into()),
            wait_for_review: true,
        },
    )
    .await;
    assert!(matches!(complete_repro, IpcResponse::Ok { .. }));
    assert_eq!(store.get_node(flow_id, "fix-cycle").unwrap().status, "ready");

    // =========================================================================
    // 4. 工作流节点 fix-cycle 异步派发 + 子编排三层派发谱系 + RBAC 作用域拦截
    // =========================================================================
    let patch_draft = dir.path().join("fix.patch");
    fs::write(
        &patch_draft,
        "diff --git a/src/auth.rs b/src/auth.rs\n--- a/src/auth.rs\n+++ b/src/auth.rs\n@@ -1 +1,2 @@\n+if password.is_empty() { return Err(AuthError::EmptyPassword); }\n",
    )
    .unwrap();
    let verify_draft = dir.path().join("verify.md");
    fs::write(
        &verify_draft,
        "---\ntitle: 修复补丁两阶段审查\npassed: true\n---\n\
         # 修复补丁两阶段审查\n\n\
         ## 1. 自查结论\n合规性与代码质量均通过。\n\n\
         ## 2. 测试执行记录\ncargo test auth::empty_password -> 1 passed\n",
    )
    .unwrap();

    let sim_ipc = |cmd: IpcCommand| format!("[SIM:IPC:{}]", serde_json::to_string(&cmd).unwrap());
    let fix_cycle_first_script = [
        // 越权探测：子编排禁止归档顶层流
        sim_ipc(IpcCommand::FlowArchive {
            summary: Some("越权归档".into()),
            out_path: None,
        }),
        // 越权探测：子编排禁止派发作用域之外的 regression
        sim_ipc(IpcCommand::DispatchRun {
            target: "regression".into(),
            brief: "越权派发外部节点".into(),
        }),
        // 作用域内初始化 fix-cycle 并异步派发 fix-cycle/patch
        sim_ipc(IpcCommand::FlowInit {
            request: "最小化 TDD 修复空密码缺陷".into(),
            inputs_json: None,
            summary: Some("初始化 fix-cycle".into()),
        }),
        sim_ipc(IpcCommand::DispatchRun {
            target: "fix-cycle/patch".into(),
            brief: format!(
                "[SIM:REGISTER:fix-patch:{}]\n[SIM:AGENT_SEND:$PARENT:next:补丁与回归单测已完成]",
                patch_draft.display()
            ),
        }),
    ]
    .join("\n");

    let fix_dispatch = call_with(
        root_orch_token.clone(),
        IpcCommand::DispatchRun {
            target: "fix-cycle".into(),
            brief: fix_cycle_first_script,
        },
    )
    .await;
    let fix_cycle_run_id = match fix_dispatch {
        IpcResponse::Ok { data } => {
            assert_eq!(data["async"], true);
            assert_eq!(data["role"], "sub_orchestrator");
            assert_eq!(data["dispatched_by_run_id"], root_run_id);
            data["run_id"].as_str().unwrap().to_string()
        }
        other => panic!("Async DispatchRun fix-cycle failed: {other:?}"),
    };

    // 等待 fix-cycle/patch 被子编排派发、完成并主动发消息唤醒 fix-cycle 子编排
    wait_until("fix-cycle/patch dispatched by fix-cycle and delivered message back", || {
        let sessions = store.list_agent_sessions(flow_id).unwrap_or_default();
        let Some(patch_sess) = sessions.iter().find(|s| s.node_key == "fix-cycle/patch") else {
            return false;
        };
        let msgs = store
            .list_agent_messages(flow_id, Some(&patch_sess.run_id))
            .unwrap_or_default();
        patch_sess.status == "completed"
            && patch_sess.dispatched_by_run_id.as_deref() == Some(fix_cycle_run_id.as_str())
            && msgs.iter().any(|m| {
                m.kind == "agent_message"
                    && m.to_run_id == fix_cycle_run_id
                    && m.delivery_status == "delivered_resumed"
            })
    })
    .await;

    // 断言 fix-cycle 在派发并等待 fix-cycle/patch 期间不会误发 auto_completion 给顶层总编排
    let premature_fc_auto = store
        .list_agent_messages(flow_id, Some(&fix_cycle_run_id))
        .unwrap_or_default()
        .into_iter()
        .any(|m| {
            m.kind == "auto_completion"
                && m.from_run_id.as_deref() == Some(fix_cycle_run_id.as_str())
                && m.to_run_id == root_run_id
        });
    assert!(
        !premature_fc_auto,
        "子编排 fix-cycle 在等待子节点期间绝不应向顶层总编排发送 auto_completion"
    );

    // 断言子编排轨迹完整落盘（派发指令 + 越权拦截工具结果 + 子节点回传通知作为 system + 助手回复）
    let sub_orch_logs = store
        .list_transcript_items(flow_id, Some("subagent"), Some("fix-cycle"))
        .unwrap();
    assert!(
        sub_orch_logs
            .iter()
            .any(|l| l.role == "system" && l.metadata_json.contains("\"is_dispatch_brief\":true")),
        "工作流节点子编排应记录初始派发指令"
    );
    assert!(
        sub_orch_logs.iter().any(|l| l.role == "system"
            && l.metadata_json.contains("\"from_node_key\":\"fix-cycle/patch\"")
            && l.content.contains("补丁与回归单测已完成")),
        "子节点回传给子编排的消息应以 system 角色落盘"
    );
    assert!(
        !sub_orch_logs
            .iter()
            .any(|l| l.role == "human" && l.content.contains("补丁与回归单测已完成")),
        "子节点回传消息不应被误记为 human 角色"
    );
    assert!(
        sub_orch_logs.iter().any(|l| l.role == "assistant"),
        "工作流节点子编排应持久化助手响应轨迹"
    );
    let forbidden_count = sub_orch_logs
        .iter()
        .filter(|l| l.role == "tool_result" && l.content.contains("[FORBIDDEN]"))
        .count();
    assert!(forbidden_count >= 2, "子编排两次越权调用应被 FORBIDDEN 拦截");

    // 子编排继续推进 fix-cycle/patch 完成 -> 派发 fix-cycle/self-review -> 收敛 fix-cycle/end -> 主动发消息给总编排
    let sub_orch_token = signer
        .sign(&RunTokenClaims {
            token_id: "tok-sub-fix".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-hier".into(),
            flow_id: flow_id.into(),
            node_key: Some("fix-cycle".into()),
            agent_run_id: Some(fix_cycle_run_id.clone()),
            parent_run_id: Some(root_run_id.clone()),
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    let comp_patch = call_with(
        sub_orch_token.clone(),
        IpcCommand::NodeComplete {
            target: "fix-cycle/patch".into(),
            output: "next".into(),
            summary: Some("补丁齐全，进入 self-review".into()),
            wait_for_review: true,
        },
    )
    .await;
    assert!(matches!(comp_patch, IpcResponse::Ok { .. }));

    let sr_dispatch = call_with(
        sub_orch_token.clone(),
        IpcCommand::DispatchRun {
            target: "fix-cycle/self-review".into(),
            brief: format!(
                "[SIM:REGISTER:verify-report:{}]\n[SIM:REPORT:next:两阶段审查通过]",
                verify_draft.display()
            ),
        },
    )
    .await;
    let sr_run_id = match sr_dispatch {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("DispatchRun self-review failed: {other:?}"),
    };

    wait_until("self-review finished and reported to fix-cycle", || {
        store
            .get_agent_session(&sr_run_id)
            .is_ok_and(|s| s.status == "completed" && s.parent_notified)
    })
    .await;

    assert!(matches!(
        call_with(
            sub_orch_token.clone(),
            IpcCommand::NodeComplete {
                target: "fix-cycle/self-review".into(),
                output: "next".into(),
                summary: Some("自审通过".into()),
                wait_for_review: true,
            },
        )
        .await,
        IpcResponse::Ok { .. }
    ));
    assert!(matches!(
        call_with(
            sub_orch_token.clone(),
            IpcCommand::NodeComplete {
                target: "fix-cycle/end".into(),
                output: "next".into(),
                summary: Some("子流收敛".into()),
                wait_for_review: true,
            },
        )
        .await,
        IpcResponse::Ok { .. }
    ));
    // 子流 end 收敛本身不越权完成父工作流节点，需由子流编排显式汇报/收口
    assert_eq!(store.get_node(flow_id, "fix-cycle").unwrap().status, "running");
    assert!(matches!(
        call_with(
            sub_orch_token.clone(),
            IpcCommand::AgentSend {
                to_session: root_run_id.clone(),
                message: "fix-cycle 子工作流全部完成".into(),
                output: Some("next".into()),
                artifacts: vec![
                    "fix-cycle/patch.fix-patch".into(),
                    "fix-cycle/self-review.verify-report".into(),
                ],
                metadata: serde_json::json!({}),
            },
        )
        .await,
        IpcResponse::Ok { .. }
    ));
    // 子流编排携出口汇报且客观检查全部通过后，fix-cycle 直接置为 completed 并激活下游 regression；
    // 顶层总编排随后显式调用 NodeComplete("fix-cycle") 亦保持幂等成功
    assert_eq!(store.get_node(flow_id, "fix-cycle").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "regression").unwrap().status, "ready");
    assert!(matches!(
        call_with(
            root_orch_token.clone(),
            IpcCommand::NodeComplete {
                target: "fix-cycle".into(),
                output: "next".into(),
                summary: Some("顶层编排验收子流产物并推进".into()),
                wait_for_review: true,
            },
        )
        .await,
        IpcResponse::Ok { .. }
    ));
    assert_eq!(store.get_node(flow_id, "regression").unwrap().status, "ready");

    // 验证 zf agent list 完整返回三层派发谱系
    let agent_list_resp = call_with(
        root_orch_token.clone(),
        IpcCommand::AgentList {
            node_key: None,
            dispatched_by: None,
            status: None,
        },
    )
    .await;
    match agent_list_resp {
        IpcResponse::Ok { data } => {
            assert!(data["count"].as_u64().unwrap() >= 5);
        }
        other => panic!("AgentList failed: {other:?}"),
    }

    // =========================================================================
    // 5. 阻塞式审批与评审验证：Ask、ReviewSubmit、以及 review_gate 均阻塞直至人类审批后返回
    // =========================================================================
    let test_report_draft = dir.path().join("regression.md");
    fs::write(
        &test_report_draft,
        "---\ntitle: 全量回归验收报告\npassed: true\n---\n\
         # 全量回归验收报告\n\n\
         ## 1. 集成测试摘要\n全量回归 42/42 用例全部通过。\n\n\
         ## 2. 用例明细与归因\n包含空密码边界回归测试。\n",
    )
    .unwrap();

    let reg_dispatch = call_with(
        root_orch_token.clone(),
        IpcCommand::DispatchRun {
            target: "regression".into(),
            brief: format!(
                "[SIM:REGISTER:test-report:{}]\n[SIM:AGENT_SEND:$PARENT:-:已登记全量回归报告，待人工审核]",
                test_report_draft.display()
            ),
        },
    )
    .await;
    let reg_run_id = match reg_dispatch {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("DispatchRun regression failed: {other:?}"),
    };
    wait_until("regression registered test-report and notified parent", || {
        store
            .get_agent_session(&reg_run_id)
            .is_ok_and(|s| s.status == "completed" && s.parent_notified)
    })
    .await;

    // 5a. 测试阻塞式 zf ask（不设超时，必须一直阻塞到人类提交回答）
    let ask_ep = endpoint.clone();
    let ask_tok = root_orch_token.clone();
    let ask_handle = tokio::spawn(async move {
        send_ipc_request(
            &ask_ep,
            &IpcEnvelope {
                token: ask_tok,
                command: IpcCommand::Ask {
                    payload: ApprovalPayload::Question {
                        questions: vec![],
                        title: "发布分支确认".into(),
                        prompt: "是否同步合并至 release/2.1？".into(),
                        fields: vec![QuestionField {
                            key: "merge_release".into(),
                            label: "合并策略".into(),
                            field_type: QuestionFieldType::SingleSelect,
                            required: true,
                            options: vec!["同步合并".into(), "仅合入 main".into()],
                            default_value: None,
                        }],
                    },
                    resume_session_id: None,
                },
            },
        )
        .await
        .unwrap()
    });

    wait_until("pending question created", || {
        store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!ask_handle.is_finished(), "Ask 在人类回答前必须保持阻塞");

    let q_apr = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(
            &q_apr.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "merge_release": "同步合并" }),
                notes: Default::default(),
            },
        )
        .unwrap();
    let ask_res = ask_handle.await.unwrap();
    assert!(matches!(ask_res, IpcResponse::Approved { .. }));

    // 5b. v5：未提供人工审核交付件时 NodeComplete 必须返回 CHECK_FAILED；
    //     由节点主动调用阻塞式 ReviewSubmit(wait=true) 阻塞直到人类批准并生成审核交付件 -> 再收口完成
    let premature_comp = call_with(
        root_orch_token.clone(),
        IpcCommand::NodeComplete {
            target: "regression".into(),
            output: "next".into(),
            summary: Some("未人工审核直接验收应被拒绝".into()),
            wait_for_review: true,
        },
    )
    .await;
    assert!(
        matches!(premature_comp, IpcResponse::Err { ref code, .. } if code == "CHECK_FAILED"),
        "未人工审核时 NodeComplete 必须返回 CHECK_FAILED，实际: {premature_comp:?}"
    );

    let reg_exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "tok-reg-review".into(),
            role: RunRole::Executor,
            workspace_id: "ws-orch-e2e".into(),
            flow_id: flow_id.into(),
            node_key: Some("regression".into()),
            agent_run_id: Some(reg_run_id.clone()),
            parent_run_id: Some(root_run_id.clone()),
            allowed_artifacts: vec!["regression.test-report".into()],
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();
    let rev_ep = endpoint.clone();
    let rev_handle = tokio::spawn(async move {
        send_ipc_request(
            &rev_ep,
            &IpcEnvelope {
                token: reg_exec_token,
                command: IpcCommand::ReviewSubmit {
                    artifact_key: "regression.test-report".into(),
                    patchset_version: None,
                    title: Some("全量回归验收报告评审".into()),
                    wait: true,
                },
            },
        )
        .await
        .unwrap()
    });

    wait_until("pending artifact review approval created", || {
        store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| a.kind == ApprovalKind::ArtifactReview && a.status == ApprovalStatus::Pending)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!rev_handle.is_finished(), "主动发起阻塞式 ReviewSubmit 在人类审批前必须保持阻塞");

    let rev_apr = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.kind == ApprovalKind::ArtifactReview && a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(
            &rev_apr.approval_id,
            ApprovalVerdict::Approve {
                summary: Some("回归验收通过，准予归档".into()),
                resolve_open_blockers: false,
            },
        )
        .unwrap();

    let rev_res = rev_handle.await.unwrap();
    assert!(
        matches!(rev_res, IpcResponse::Approved { .. }),
        "人类批准后 ReviewSubmit 必须返回 Approved，实际: {rev_res:?}"
    );

    // 审核通过后由节点收口并由总编排验收推进
    engine
        .report_node_completion(
            flow_id,
            "regression",
            "next",
            "回归验收已通过人工审核",
            vec!["regression.test-report".into()],
            serde_json::json!({}),
        )
        .unwrap();
    let comp_res = call_with(
        root_orch_token.clone(),
        IpcCommand::NodeComplete {
            target: "regression".into(),
            output: "next".into(),
            summary: Some("回归报告已通过人工审核，验收推进".into()),
            wait_for_review: true,
        },
    )
    .await;
    match comp_res {
        IpcResponse::Ok { data } => {
            assert_eq!(data["node"]["status"], "completed");
            assert_eq!(data["waiting_review"], false);
        }
        other => panic!("NodeComplete after human review failed: {other:?}"),
    }
    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "ready");

    // =========================================================================
    // 6. 归档打包并校验 RESUME.md 中包含详细 Agent 派发会话登记表
    // =========================================================================
    let archive_resp = call_with(
        root_orch_token.clone(),
        IpcCommand::FlowArchive {
            summary: Some("登录空密码 500 缺陷已彻底修复、评审通过并归档".into()),
            out_path: None,
        },
    )
    .await;
    let (archive_path, manifest_path) = match archive_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["flow"]["status"], "archived");
            (
                PathBuf::from(data["archive"]["archive_path"].as_str().unwrap()),
                PathBuf::from(data["archive"]["manifest_path"].as_str().unwrap()),
            )
        }
        other => panic!("FlowArchive failed: {other:?}"),
    };
    assert!(archive_path.exists());
    assert!(manifest_path.exists());

    let resume_md = fs::read_to_string(engine.vault().flow_dir(flow_id).join("RESUME.md")).unwrap();
    assert!(resume_md.contains("已派发 Agent 会话登记表"));
    assert!(resume_md.contains(&repro_run_id));
    assert!(resume_md.contains(&fix_cycle_run_id));

    let tar_file = fs::File::open(&archive_path).unwrap();
    let decoder = zstd::stream::read::Decoder::new(tar_file).unwrap();
    let mut tar_archive = tar::Archive::new(decoder);
    let mut entry_paths: Vec<String> = Vec::new();
    for entry in tar_archive.entries().unwrap() {
        let e = entry.unwrap();
        entry_paths.push(e.path().unwrap().to_string_lossy().replace('\\', "/"));
    }
    assert!(entry_paths.iter().any(|p| p.ends_with("/README.md")));
    assert!(entry_paths.iter().any(|p| p.ends_with("/RESUME.md")));
    assert!(entry_paths.iter().any(|p| p.ends_with("/events.jsonl")));
    assert!(entry_paths.iter().any(|p| p.ends_with("/flow.yaml")));

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn manual_node_interrupt_writes_human_block_and_notifies_parent_without_retry() {
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{
        ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, QuestionField,
        QuestionFieldType, RunRole, RunTokenClaims,
    };
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-stop", "StopGuard", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: stop-guard-demo
name: 人工停止不唤醒编排测试
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: zf.core/worker
    artifacts:
      - name: prd
        type: markdown
        template: crates/zf-orchestrator/tests/fixtures/feature-delivery/templates/prd.md
        path: review/prd.md
"#;
    let flow_id = "flow-stop-guard-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &root).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("stop-guard-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-stop",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 1. 测试：审批工具发起后持续阻塞直至人类提交裁决（已无热等待超时挂起）
    let node_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-clarify-ask".into(),
            role: RunRole::Executor,
            workspace_id: "ws-stop".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: Some(orch_sess.run_id.clone()),
            allowed_artifacts: vec!["prd".into()],
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();
    let ep_c = endpoint.clone();
    // 1b. 持续阻塞至人类提交回答后直接返回 Approved
    let ep_c2 = ep_c.clone();
    let ask_task = tokio::spawn(async move {
        send_ipc_request(
            &ep_c2,
            &IpcEnvelope {
                token: node_tok,
                command: IpcCommand::Ask {
                    payload: ApprovalPayload::Question {
                        questions: vec![],
                        title: "确认方案".into(),
                        prompt: "请选择实现路径".into(),
                        fields: vec![QuestionField {
                            key: "plan".into(),
                            label: "方案".into(),
                            field_type: QuestionFieldType::SingleSelect,
                            required: true,
                            options: vec!["方案 A".into(), "方案 B".into()],
                            default_value: Some("方案 A".into()),
                        }],
                    },
                    resume_session_id: None,
                },
            },
        )
        .await
        .unwrap()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        if store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !ask_task.is_finished(),
        "Ask 应持续阻塞至人类回复"
    );
    let apr = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(
            &apr.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "plan": "方案 A" }),
                notes: Default::default(),
            },
        )
        .unwrap();
    let ask_resp = ask_task.await.unwrap();
    assert!(
        matches!(ask_resp, IpcResponse::Approved { .. }),
        "人类提交回答后必须返回 Approved，实际得到: {ask_resp:?}"
    );

    // 2. 测试：异步派发一个长运行节点，随后人工主动停止该节点，验证绝不发送 auto_completion 也不唤醒编排 Agent
    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    // 等待节点真正进入 active_runs（运行中）
    let wait_run_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < wait_run_deadline {
        if orch.active_node_keys(flow_id).iter().any(|k| k == "clarify") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(orch.active_node_keys(flow_id).iter().any(|k| k == "clarify"));

    // 人工主动停止该节点
    let stopped_node = orch.interrupt_node(flow_id, "clarify").await.unwrap();
    assert_eq!(stopped_node.status, "interrupted");

    // 留出充足时间让后台任务收尾：节点/会话保持 interrupted，工具自动写入 human 阻断标记，
    // 并向上级编排发送 node_blocked 通知；绝不发送自动完成/失败通知，也不触发重试。
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "interrupted");
    assert_eq!(
        store.get_agent_session(&receipt.run_id).unwrap().status,
        "interrupted"
    );
    let block = store
        .get_node_block(flow_id, "clarify")
        .unwrap()
        .expect("人工打断必须自动写入 node_blocks 阻断标记");
    assert_eq!(block.source, "human");
    assert!(block.reason.contains("用户主动停止节点"));
    let msgs = store.list_agent_messages(flow_id, None).unwrap();
    assert_eq!(
        msgs.len(),
        1,
        "人工打断后应仅向上级编排发送 1 条 node_blocked 通知，实际消息: {msgs:?}"
    );
    let blocked_msg = &msgs[0];
    assert_eq!(blocked_msg.kind, "agent_message");
    assert_eq!(blocked_msg.from_node_key, "clarify");
    assert_eq!(blocked_msg.to_node_key, "_orchestrator");
    assert_eq!(blocked_msg.metadata["source"], "node_blocked");
    assert_eq!(blocked_msg.metadata["exit_status"], "blocked");
    assert_eq!(blocked_msg.metadata["block_source"], "human");
    assert_eq!(blocked_msg.metadata["block_reason"], "用户主动停止节点");
    assert!(blocked_msg.content.contains("用户主动停止节点"));
    assert!(blocked_msg.content.contains("严禁"));
    assert!(!blocked_msg.content.contains("自动验收通过"));
    assert!(!blocked_msg.content.contains("zf dispatch complete"));
    let orch_transcripts = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        !orch_transcripts.is_empty(),
        "人工打断后应发送阻断通知唤醒上级编排 Agent"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 回归验证问题 1：
/// 派发一个无任何必填交付产物的节点，当运行时发生错误（如模型不可用）退出时：
/// 1. 节点与会话状态必须落盘为 `failed`（而非 `completed`）；
/// 2. 自动通知编排 Agent 时必须明确标识 `exit_status=failed` 与错误原因，且绝不误导编排 Agent 调用 `zf dispatch complete`；
/// 3. 即便编排 Agent 强行尝试 `NodeComplete`，引擎也必须拒绝完成失败节点。
#[tokio::test]
async fn dispatched_agent_runtime_failure_reports_failed_not_completed_even_without_deliverables() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-fail", "FailCheck", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: no-deliverable-fail
name: 无产物节点异常中止测试
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: check-env
    order: 1
    name: 环境巡检（无交付产物）
    kind: task
    agent: zf.core/worker
    runtime: stub
    model: stub/v1
  - id: end
    order: 2
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: check-env
  - id: e2
    source: check-env
    source_output: next
    target: end
"#;
    let flow_id = "flow-fail-nodeliv";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_fail");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &root).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("fail-exit-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-fail",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();
    let root_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-fail-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-fail".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some(root_sess.run_id.clone()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    // 异步派发无交付产物节点，模拟运行时“模型不可用”错误
    let disp_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::DispatchRun {
                target: "check-env".into(),
                brief: "[SIM:FAIL:model claude-opus-4-6 is unavailable]".into(),
            },
        },
    )
    .await
    .unwrap();
    let run_id = match disp_resp {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("dispatch failed: {other:?}"),
    };

    wait_until("auto_failure delivered to orchestrator", || {
        store
            .list_agent_messages(flow_id, Some(&run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "auto_failure"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            })
    })
    .await;

    let sess = store.get_agent_session(&run_id).unwrap();
    assert_eq!(sess.status, "failed", "运行错误中止时会话状态必须为 failed");
    let node = store.get_node(flow_id, "check-env").unwrap();
    assert_eq!(node.status, "failed", "运行错误中止时节点状态必须为 failed");

    let msgs = store.list_agent_messages(flow_id, Some(&run_id)).unwrap();
    let fail_msg = msgs.iter().find(|m| m.kind == "auto_failure").unwrap();
    assert_eq!(fail_msg.metadata["exit_status"], "failed");
    assert!(fail_msg.content.contains("model claude-opus-4-6 is unavailable"));
    assert!(fail_msg.content.contains("严禁"));
    assert!(
        !fail_msg.content.contains("自动验收通过，请调用 `zf dispatch complete"),
        "失败通知绝不可建议编排调用 zf dispatch complete: {}",
        fail_msg.content
    );

    // 即使编排 Agent 误尝试标记失败节点完成，引擎也必须拒绝
    let comp_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::NodeComplete {
                target: "check-env".into(),
                output: "next".into(),
                summary: Some("误判完成".into()),
                wait_for_review: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(comp_resp, IpcResponse::Err { .. }),
        "引擎必须拒绝完成 failed 状态节点: {comp_resp:?}"
    );

    // AgentInspect 应明确暴露 exit_status / exit_status_label
    let inspect_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok,
            command: IpcCommand::AgentInspect {
                session: run_id.clone(),
            },
        },
    )
    .await
    .unwrap();
    match inspect_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["exit_status"], "failed");
            assert_eq!(data["exit_status_label"], "错误中止");
        }
        other => panic!("AgentInspect failed: {other:?}"),
    }

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 回归验证问题 2：
/// 1. 工作流节点（含静态子工作流与动态裂化子工作流）自动继承下属全部子节点需交付的产物，零拷贝不额外复制文件；
/// 2. 子工作流（与普通节点）通过 `zf agent send` / `zf node report` / 自动退出返回时，工具自动验收并向编排 Agent 汇报交付情况；
/// 3. 若子交付产物缺失，工作流节点不能被 `complete_node` 放行。
#[tokio::test]
async fn workflow_node_auto_inherits_child_deliverables_without_copy_and_auto_verifies_on_return() {
    use chrono::Utc;
    use zf_contracts::ipc::{DynamicSplitItem, IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_engine::RegisterArtifactParams;
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-inh", "InheritCheck", dir.path(), &root, store.clone()).unwrap();

    // A) 静态工作流节点继承验证（hotfix-triage -> fix-cycle 继承 patch.fix-patch + self-review.verify-report）
    let hotfix_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/hotfix-triage");
    let raw_hotfix = fs::read_to_string(hotfix_pkg_dir.join("workflow.zf.yaml"))
        .expect("read hotfix-triage workflow.zf.yaml");
    let hotfix_stub = raw_hotfix.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );
    let flow_id = "flow-inherit-static";
    engine
        .start_flow(flow_id, &hotfix_stub, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &hotfix_pkg_dir).unwrap();

    // 尚未登记任何子产物时，检查 fix-cycle 必须自动继承两个子节点的必填产物
    let chk_before = engine
        .check_node_deliverables(flow_id, Some("fix-cycle"), true)
        .unwrap();
    assert!(!chk_before.complete);
    assert!(!chk_before.passed);
    assert_eq!(
        chk_before.required,
        vec![
            "fix-cycle/patch.fix-patch".to_string(),
            "fix-cycle/self-review.verify-report".to_string()
        ]
    );
    assert_eq!(chk_before.missing.len(), 2);
    assert_eq!(
        chk_before.inherited_from_nodes,
        vec![
            "fix-cycle/patch".to_string(),
            "fix-cycle/self-review".to_string()
        ]
    );

    // 推进 repro 并进入 fix-cycle
    engine.dispatch_node(flow_id, "repro").unwrap();
    let rc_draft = dir.path().join("rc.md");
    fs::write(
        &rc_draft,
        "---\ntitle: RC\nseverity: high\nreproducible: true\n---\n# RC\n## 1. 问题现象与复现步骤\nA\n## 2. 根因分析与证据链\nB\n## 3. 影响范围与最小修复方案\nC\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "repro",
            artifact_name: "root-cause",
            from_path: Some(rc_draft),
            from_git: false,
            registered_by: "debugger",
        })
        .unwrap();
    engine.complete_node(flow_id, "repro").unwrap();

    // 启动 IPC + Orchestrator，验证 fix-cycle 子编排通过 zf agent send 返回时工具自动验收并汇报
    let zpf_dir = dir.path().join("zpf_inh");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &root).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("inherit-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-inh",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();
    let root_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-inh-root".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-inh".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some(root_sess.run_id.clone()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    // 仅先登记 patch 产物，缺 verify-report，然后派发 fix-cycle 并主动回报上级
    let patch_f = dir.path().join("p.patch");
    fs::write(&patch_f, "diff --git a/a.rs b/a.rs\n+fn f() {}\n").unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "fix-cycle/patch",
            artifact_name: "fix-patch",
            from_path: Some(patch_f),
            from_git: false,
            registered_by: "developer",
        })
        .unwrap();

    let disp_fc = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::DispatchRun {
                target: "fix-cycle".into(),
                brief: "[SIM:AGENT_SEND:$PARENT:-:先汇报进度，尚缺自审报告]".into(),
            },
        },
    )
    .await
    .unwrap();
    let fc_run_id = match disp_fc {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("dispatch fix-cycle failed: {other:?}"),
    };

    wait_until("fix-cycle partial return delivered with auto acceptance", || {
        store
            .list_agent_messages(flow_id, Some(&fc_run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "agent_message"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            })
    })
    .await;

    let fc_msgs = store.list_agent_messages(flow_id, Some(&fc_run_id)).unwrap();
    let first_ret = fc_msgs
        .iter()
        .find(|m| m.kind == "agent_message" && m.to_run_id == root_sess.run_id)
        .unwrap();
    assert_eq!(first_ret.metadata["deliverables_passed"], false);
    assert!(first_ret.content.contains("工具自动验收结论"));
    assert!(first_ret.content.contains("fix-cycle/patch.fix-patch"));
    assert!(first_ret.content.contains("fix-cycle/self-review.verify-report"));
    assert!(first_ret.content.contains("缺失"));

    // 缺失子产物时完成工作流节点 fix-cycle 必须失败
    assert!(engine
        .complete_node_with_output(flow_id, "fix-cycle", Some("next"), None)
        .is_err());
    // 重置状态回 running 以便补齐后再验收
    let mut fc_node = store.get_node(flow_id, "fix-cycle").unwrap();
    fc_node.status = "running".into();
    store.upsert_node(&fc_node).unwrap();

    // 补齐 verify-report，再次校验：零拷贝（总 artifact_versions 为 3 = repro + patch + self-review，没有任何复制副本）
    let ver_f = dir.path().join("verify.md");
    fs::write(
        &ver_f,
        "---\ntitle: Verify\npassed: true\n---\n# Verify\n## 1. 自查结论\nOK\n## 2. 测试执行记录\nPASS\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "fix-cycle/self-review",
            artifact_name: "verify-report",
            from_path: Some(ver_f),
            from_git: false,
            registered_by: "reviewer",
        })
        .unwrap();

    let all_vers = store.list_artifact_versions(flow_id).unwrap();
    assert_eq!(
        all_vers.len(),
        3,
        "工作流节点继承子交付产物不得拷贝副本"
    );

    // 将内部子节点标记完成，验证工作流节点递归子节点检查 + 零拷贝继承全部通过
    for nk in ["fix-cycle/patch", "fix-cycle/self-review", "fix-cycle/end"] {
        let mut n = store.get_node(flow_id, nk).unwrap();
        n.status = "completed".into();
        n.active_output = Some("next".into());
        store.upsert_node(&n).unwrap();
    }

    let chk_after = engine
        .check_node_deliverables(flow_id, Some("fix-cycle"), true)
        .unwrap();
    assert!(chk_after.passed);
    assert!(chk_after.complete);
    assert!(chk_after.children_ok);
    assert_eq!(chk_after.registered.len(), 2);
    assert!(chk_after.missing.is_empty());
    assert!(chk_after
        .items
        .iter()
        .all(|i| i.inherited && i.status == "delivered"));

    // B) 动态工作流节点继承验证（feature-delivery -> dev-tasks 裂化前不可通过，裂化后继承全部动态子工作流的子产物）
    let fd_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/feature-delivery");
    let raw_fd = fs::read_to_string(fd_pkg_dir.join("workflow.zf.yaml"))
        .expect("read feature-delivery workflow.zf.yaml");
    let fd_flow = "flow-inherit-dynamic";
    engine
        .start_flow(fd_flow, &raw_fd, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(fd_flow, &fd_pkg_dir).unwrap();

    // 裂化前检查 dev-tasks：模板含必填子产物，不得误报 complete=true
    let dyn_before = engine
        .check_node_deliverables(fd_flow, Some("dev-tasks"), false)
        .unwrap();
    assert!(
        !dyn_before.complete,
        "未裂化的 dynamic workflow 节点有模板必填子产物时不能报告 complete=true"
    );

    // 将 dev-tasks 置为 ready 并裂化为两个动态子工作流 mod-a / mod-b
    let mut dt = store.get_node(fd_flow, "dev-tasks").unwrap();
    dt.status = "ready".into();
    store.upsert_node(&dt).unwrap();
    engine
        .dynamic_split_node(
            fd_flow,
            "dev-tasks",
            vec![
                DynamicSplitItem {
                    id: "mod-a".into(),
                    title: "模块 A".into(),
                    brief: None,
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: Vec::new(),
                    inputs: Default::default(),
                    ..Default::default()
                },
                DynamicSplitItem {
                    id: "mod-b".into(),
                    title: "模块 B".into(),
                    brief: None,
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: Vec::new(),
                    inputs: Default::default(),
                    ..Default::default()
                },
            ],
            Vec::new(),
        )
        .unwrap();

    let dyn_after_split = engine
        .check_node_deliverables(fd_flow, Some("dev-tasks"), false)
        .unwrap();
    assert_eq!(
        dyn_after_split.required,
        vec![
            "dev-tasks/mod-a/implement.code-changes".to_string(),
            "dev-tasks/mod-a/self-verify.verify-report".to_string(),
            "dev-tasks/mod-b/implement.code-changes".to_string(),
            "dev-tasks/mod-b/self-verify.verify-report".to_string(),
        ]
    );
    let mod_a_chk = engine
        .check_node_deliverables(fd_flow, Some("dev-tasks/mod-a"), false)
        .unwrap();
    assert_eq!(
        mod_a_chk.required,
        vec![
            "dev-tasks/mod-a/implement.code-changes".to_string(),
            "dev-tasks/mod-a/self-verify.verify-report".to_string(),
        ]
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn isolated_git_worktree_captures_and_merges_without_crosstalk() {
    use std::process::Command;

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    Command::new("git").args(["init", "-b", "main"]).arg(&repo).output().unwrap();
    Command::new("git").arg("-C").arg(&repo).args(["config", "user.email", "test@zeroflow.dev"]).output().unwrap();
    Command::new("git").arg("-C").arg(&repo).args(["config", "user.name", "ZeroFlow Test"]).output().unwrap();
    fs::write(repo.join("README.md"), "# base\n").unwrap();
    Command::new("git").arg("-C").arg(&repo).args(["add", "."]).output().unwrap();
    Command::new("git").arg("-C").arg(&repo).args(["commit", "--no-gpg-sign", "-m", "init"]).output().unwrap();

    let root = repo_root();
    let truth_root = dir.path().join("truth");
    let store = Store::open(&dir.path().join("wt.db")).unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        "ws-wt",
        "WT",
        &repo,
        &root,
        Some(truth_root),
        store.clone(),
    )
    .unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: wt-demo
name: 真实 Worktree 隔离测试流
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: stub
shared:
  runtime: stub
nodes:
  - id: task-a
    order: 1
    name: 隔离任务 A
    worktree: isolated
    artifacts:
      - name: patch
        type: code
        path: impl/a.patch
"#;
    let flow_id = "flow-wt-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_wt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &repo).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("wt-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wt",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let _ = orch
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "准备在隔离 worktree 写代码",
            Some("stub"),
        )
        .await;

    let wt_dir = engine
        .get_node_worktree_dir(flow_id, "task-a")
        .expect("isolated node must acquire real git worktree");
    assert!(wt_dir.is_dir());
    assert_ne!(wt_dir, repo);

    fs::write(wt_dir.join("feature_a.rs"), "pub fn a() -> i32 { 42 }\n").unwrap();
    assert!(!repo.join("feature_a.rs").exists());

    let rec = engine
        .register_artifact(zf_engine::RegisterArtifactParams {
            flow_id,
            node_key: "task-a",
            artifact_name: "patch",
            from_path: None,
            from_git: true,
            registered_by: "worker",
        })
        .unwrap();
    assert!(rec.changed_files.contains(&"feature_a.rs".to_string()));
    assert!(!repo.join("feature_a.rs").exists());

    let merged = orch.finalize_node_worktree(flow_id, "task-a").await.unwrap();
    assert_eq!(merged, Some(true));
    assert!(repo.join("feature_a.rs").is_file());
    assert!(engine.get_node_worktree_dir(flow_id, "task-a").is_none());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 初始化带初始提交的本地 Git 仓库（供 Worktree 恢复测试复用）。
fn init_git_test_repo(repo: &std::path::Path) {
    use std::process::Command;

    fs::create_dir_all(repo).unwrap();
    Command::new("git")
        .args(["init", "-b", "main"])
        .arg(repo)
        .output()
        .unwrap();
    git_in(repo, &["config", "user.email", "test@zeroflow.dev"]);
    git_in(repo, &["config", "user.name", "ZeroFlow Test"]);
    fs::write(repo.join("README.md"), "# base\n").unwrap();
    git_in(repo, &["add", "."]);
    git_in(repo, &["commit", "--no-gpg-sign", "-m", "init"]);
}

/// 在指定目录执行 Git 命令并断言成功，返回标准输出。
fn git_in(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} 执行失败: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// 仅含一个 `worktree: isolated` 任务的测试工作流。
fn isolated_worktree_test_yaml() -> &'static str {
    r#"
schema: zeroflow/v1
id: wt-recovery-demo
name: Worktree 恢复测试流
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: stub
shared:
  runtime: stub
nodes:
  - id: task-a
    order: 1
    name: 隔离任务 A
    worktree: isolated
    artifacts:
      - name: patch
        type: code
        path: impl/a.patch
"#
}

/// 验证进程重启后（内存租约与节点 Worktree 映射均丢失）恢复 isolated 节点：
/// 1. 复用磁盘上既有 Worktree，绝不重新创建或清空现场，未提交文件保留；
/// 2. 旧实例租约释放不会误删新租约接管的工作区（租约代际保护）；
/// 3. `resume_node_async` 的自定义唤醒提示词同步落库会话 `brief` 并送达 Runtime；
/// 4. 合入后清理节点 Worktree 映射。
#[tokio::test]
async fn isolated_git_worktree_recovers_after_restart_and_carries_custom_wake_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    init_git_test_repo(&repo);
    let root = repo_root();
    let truth_root = dir.path().join("truth");
    let store = Store::open(&dir.path().join("wt-restart.db")).unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        "ws-wt-restart",
        "WT Restart",
        &repo,
        &root,
        Some(truth_root.clone()),
        store.clone(),
    )
    .unwrap();
    let flow_id = "flow-wt-restart";
    engine
        .start_flow(flow_id, isolated_worktree_test_yaml(), serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_wt_restart");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &repo).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("wt-restart-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wt-restart",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let _ = orch
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "首轮执行并产生隔离工作区现场",
            Some("stub"),
        )
        .await;
    let wt_dir = engine
        .get_node_worktree_dir(flow_id, "task-a")
        .expect("isolated 节点应获取真实 Worktree");
    fs::write(wt_dir.join("feature_a.rs"), "pub fn a() -> i32 { 42 }\n").unwrap();
    fs::write(wt_dir.join("recovery_note.txt"), "恢复需保留现场\n").unwrap();

    // 模拟进程重启：重新构造 Engine 与 Orchestrator，内存租约与节点 Worktree 映射全部丢失
    let engine2 = WorkflowEngine::new_with_truth_root(
        "ws-wt-restart",
        "WT Restart",
        &repo,
        &root,
        Some(truth_root),
        store.clone(),
    )
    .unwrap();
    assert!(engine2.get_node_worktree_dir(flow_id, "task-a").is_none());
    let orch2 = OrchestratorService::new(
        engine2.clone(),
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        "ws-wt-restart",
    );
    let mut node_rec = store.get_node(flow_id, "task-a").unwrap();
    node_rec.status = "interrupted".into();
    store.upsert_node(&node_rec).unwrap();

    let wake_prompt = "[SIM:REPORT:next:自定义唤醒提示词已生效]";
    let receipt = orch2
        .resume_node_async(
            flow_id,
            "task-a",
            None,
            Some(wake_prompt),
            None,
            "_orchestrator",
            None,
        )
        .unwrap();
    assert_eq!(
        store.get_agent_session(&receipt.run_id).unwrap().brief,
        wake_prompt,
        "resume_node_async 应把调用方指定的唤醒提示词落库"
    );

    wait_until("恢复执行的会话结束", || {
        store
            .get_agent_session(&receipt.run_id)
            .is_ok_and(|s| s.status == "completed")
    })
    .await;
    let resumed_transcript = store
        .list_transcript_items(flow_id, Some("subagent"), Some("task-a"))
        .unwrap();
    assert!(
        resumed_transcript.iter().any(|t| {
            t.role == "tool_call" && t.content.contains("自定义唤醒提示词已生效")
        }),
        "Runtime 实际收到的 Prompt 应包含调用方指定的唤醒提示词: {resumed_transcript:?}"
    );

    let recovered_dir = engine2
        .get_node_worktree_dir(flow_id, "task-a")
        .expect("恢复后应重新绑定 Worktree 节点映射");
    assert_eq!(
        recovered_dir, wt_dir,
        "恢复必须复用原 Worktree，不得重建到其他路径"
    );
    assert!(wt_dir.join("feature_a.rs").is_file(), "未提交文件应保留");
    assert!(wt_dir.join("recovery_note.txt").is_file(), "未提交文件应保留");
    assert!(
        !repo.join("feature_a.rs").exists(),
        "合入前主工作区不应出现变更"
    );

    // 旧实例释放旧租约时不得误删已被新租约接管的工作区（租约代际保护）
    orch.release_flow_worktrees(flow_id);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        wt_dir.is_dir(),
        "旧租约释放不得删除新租约接管的工作区"
    );
    assert_eq!(
        engine2
            .get_node_worktree_dir(flow_id, "task-a")
            .as_deref(),
        Some(wt_dir.as_path())
    );

    let artifact = engine2
        .register_artifact(zf_engine::RegisterArtifactParams {
            flow_id,
            node_key: "task-a",
            artifact_name: "patch",
            from_path: None,
            from_git: true,
            registered_by: "worker",
        })
        .unwrap();
    assert!(artifact.changed_files.contains(&"feature_a.rs".to_string()));

    let merged = orch2.finalize_node_worktree(flow_id, "task-a").await.unwrap();
    assert_eq!(merged, Some(true));
    assert!(repo.join("feature_a.rs").is_file());
    assert!(repo.join("recovery_note.txt").is_file());
    assert!(engine2.get_node_worktree_dir(flow_id, "task-a").is_none());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证断开（目录已丢）的工作区恢复：分支与历史提交仍在仓库中时，
/// 重新执行应清理失效登记并重新附着既有分支，保留已提交快照且可继续合入。
#[tokio::test]
async fn isolated_git_worktree_recovers_when_directory_missing_and_branch_exists() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    init_git_test_repo(&repo);
    let root = repo_root();
    let truth_root = dir.path().join("truth");
    let store = Store::open(&dir.path().join("wt-missing.db")).unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        "ws-wt-missing",
        "WT Missing",
        &repo,
        &root,
        Some(truth_root.clone()),
        store.clone(),
    )
    .unwrap();
    let flow_id = "flow-wt-missing";
    engine
        .start_flow(flow_id, isolated_worktree_test_yaml(), serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_wt_missing");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &repo).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("wt-missing-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wt-missing",
    );

    let _ = orch
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "首轮写入并提交快照",
            Some("stub"),
        )
        .await;
    let wt_dir = engine
        .get_node_worktree_dir(flow_id, "task-a")
        .expect("isolated 节点应获取真实 Worktree");
    fs::write(
        wt_dir.join("committed_change.rs"),
        "pub fn committed() -> i32 { 1 }\n",
    )
    .unwrap();
    git_in(&wt_dir, &["add", "-A", "--", ".", ":!.zeroflow"]);
    git_in(
        &wt_dir,
        &[
            "-c",
            "user.name=ZeroFlow Test",
            "-c",
            "user.email=test@zeroflow.dev",
            "commit",
            "--no-gpg-sign",
            "-m",
            "snapshot-before-disconnect",
        ],
    );

    // 模拟工作区目录丢失（分支与历史提交仍保留在仓库中）
    fs::remove_dir_all(&wt_dir).unwrap();
    assert!(!wt_dir.exists());

    // 模拟进程重启后恢复
    let engine2 = WorkflowEngine::new_with_truth_root(
        "ws-wt-missing",
        "WT Missing",
        &repo,
        &root,
        Some(truth_root),
        store.clone(),
    )
    .unwrap();
    let orch2 = OrchestratorService::new(
        engine2.clone(),
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        "ws-wt-missing",
    );
    let mut node_rec = store.get_node(flow_id, "task-a").unwrap();
    node_rec.status = "interrupted".into();
    store.upsert_node(&node_rec).unwrap();

    // 直跑模式会因缺少必填交付件在收尾时返回错误，但工作区重新附着已在执行前完成
    let _ = orch2
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "断开的工作区目录应自动重新附着既有分支",
            Some("stub"),
        )
        .await;

    assert_eq!(
        engine2
            .get_node_worktree_dir(flow_id, "task-a")
            .as_deref(),
        Some(wt_dir.as_path())
    );
    assert!(wt_dir.is_dir());
    assert!(
        wt_dir.join("committed_change.rs").is_file(),
        "重新附着既有分支应恢复已提交内容"
    );
    let log = git_in(&wt_dir, &["log", "--oneline", "-1"]);
    assert!(
        log.contains("snapshot-before-disconnect"),
        "分支历史提交应被保留: {log}"
    );

    fs::write(
        wt_dir.join("after_recovery.rs"),
        "pub fn recovered() -> i32 { 2 }\n",
    )
    .unwrap();
    let artifact = engine2
        .register_artifact(zf_engine::RegisterArtifactParams {
            flow_id,
            node_key: "task-a",
            artifact_name: "patch",
            from_path: None,
            from_git: true,
            registered_by: "worker",
        })
        .unwrap();
    assert!(artifact.changed_files.contains(&"after_recovery.rs".to_string()));
    let merged = orch2.finalize_node_worktree(flow_id, "task-a").await.unwrap();
    assert_eq!(merged, Some(true));
    assert!(repo.join("committed_change.rs").is_file());
    assert!(repo.join("after_recovery.rs").is_file());

    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证目标目录非空但不是有效 Worktree（损坏/被人工占用）时：
/// 返回明确错误且绝不自动删除现场文件。
#[tokio::test]
async fn isolated_git_worktree_preserves_corrupted_directory_and_reports_clear_error() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    init_git_test_repo(&repo);
    let root = repo_root();
    let truth_root = dir.path().join("truth");
    let store = Store::open(&dir.path().join("wt-corrupted.db")).unwrap();
    let engine = WorkflowEngine::new_with_truth_root(
        "ws-wt-corrupted",
        "WT Corrupted",
        &repo,
        &root,
        Some(truth_root.clone()),
        store.clone(),
    )
    .unwrap();
    let flow_id = "flow-wt-corrupted";
    engine
        .start_flow(flow_id, isolated_worktree_test_yaml(), serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_wt_corrupted");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &repo).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("wt-corrupted-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wt-corrupted",
    );

    let _ = orch
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "首轮执行并产生隔离工作区现场",
            Some("stub"),
        )
        .await;
    let wt_dir = engine
        .get_node_worktree_dir(flow_id, "task-a")
        .expect("isolated 节点应获取真实 Worktree");

    // 破坏 Worktree 元数据并写入需人工确认的现场文件，构造“非空但不是有效 Worktree”的目录
    fs::remove_file(wt_dir.join(".git")).unwrap();
    fs::write(wt_dir.join("keep_me.txt"), "人工现场\n").unwrap();

    let engine2 = WorkflowEngine::new_with_truth_root(
        "ws-wt-corrupted",
        "WT Corrupted",
        &repo,
        &root,
        Some(truth_root),
        store.clone(),
    )
    .unwrap();
    let orch2 = OrchestratorService::new(
        engine2.clone(),
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        "ws-wt-corrupted",
    );
    let mut node_rec = store.get_node(flow_id, "task-a").unwrap();
    node_rec.status = "interrupted".into();
    store.upsert_node(&node_rec).unwrap();

    let err = orch2
        .execute_node_with_runtime(
            flow_id,
            "task-a",
            "损坏目录场景应明确报错",
            Some("stub"),
        )
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("不是有效的 Git Worktree"),
        "应返回明确的损坏目录错误: {msg}"
    );
    assert!(wt_dir.is_dir(), "损坏目录不得被自动删除");
    assert!(
        wt_dir.join("keep_me.txt").is_file(),
        "现场文件必须保留，绝不自动清理"
    );

    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证 `resume_node_async` 连续唤醒同一节点会话时，调用方 Agent 指定的唤醒提示词会同步更新
/// 既有会话 `brief`，并实际进入 Runtime 的 `ExecRequest.prompt`（而不只是回执文本）。
#[tokio::test]
async fn resume_node_async_applies_agent_supplied_wake_prompt_to_existing_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("wake-prompt.db")).unwrap();
    let engine = WorkflowEngine::new(
        "ws-wake-prompt",
        "Wake Prompt",
        dir.path(),
        &root,
        store.clone(),
    )
    .unwrap();
    let wf_yaml = r#"
schema: zeroflow/v1
id: wake-prompt-demo
name: 自定义唤醒提示词测试流
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: stub
shared:
  runtime: stub
nodes:
  - id: task-a
    order: 1
    name: 可唤醒任务
"#;
    let flow_id = "flow-wake-prompt";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_wake");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("wake-prompt-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wake-prompt",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let first_prompt = "[SIM:REPORT:next:第一轮唤醒提示词]";
    let first = orch
        .resume_node_async(
            flow_id,
            "task-a",
            None,
            Some(first_prompt),
            None,
            "_orchestrator",
            None,
        )
        .unwrap();
    wait_until("首轮唤醒完成", || {
        store
            .get_agent_session(&first.run_id)
            .is_ok_and(|s| s.status == "completed")
            && store
                .get_node_report(flow_id, "task-a")
                .ok()
                .flatten()
                .is_some_and(|r| r.summary == "第一轮唤醒提示词")
    })
    .await;
    let attempt_before = store.get_agent_session(&first.run_id).unwrap().attempt;

    let mut node_rec = store.get_node(flow_id, "task-a").unwrap();
    node_rec.status = "interrupted".into();
    store.upsert_node(&node_rec).unwrap();

    let second_prompt = "[SIM:REPORT:next:第二轮 Agent 自定义唤醒]";
    let second = orch
        .resume_node_async(
            flow_id,
            "task-a",
            None,
            Some(second_prompt),
            None,
            "_orchestrator",
            None,
        )
        .unwrap();
    assert_eq!(second.run_id, first.run_id, "应复用既有会话而非创建新会话");
    let resumed_sess = store.get_agent_session(&first.run_id).unwrap();
    assert_eq!(
        resumed_sess.brief, second_prompt,
        "既有会话的 brief 必须同步为调用方指定的唤醒提示词"
    );
    assert_eq!(
        resumed_sess.attempt,
        attempt_before + 1,
        "唤醒既有会话应递增 attempt"
    );

    wait_until("第二轮自定义唤醒完成", || {
        store
            .get_node_report(flow_id, "task-a")
            .ok()
            .flatten()
            .is_some_and(|r| r.summary == "第二轮 Agent 自定义唤醒")
            && store
                .get_agent_session(&first.run_id)
                .is_ok_and(|s| s.status == "completed")
    })
    .await;
    let transcript = store
        .list_transcript_items(flow_id, Some("subagent"), Some("task-a"))
        .unwrap();
    assert!(
        transcript
            .iter()
            .any(|t| t.content.contains(second_prompt)),
        "唤醒记录应包含调用方指定的唤醒提示词"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

fn subworkflow_stop_test_yaml() -> &'static str {
    r#"
schema: zeroflow/v1
id: stop-cascade-demo
name: 停止级联测试流
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    agent: zf.core/worker
  - id: dev
    order: 2
    name: 开发子流
    kind: workflow
    agent: zf.core/orchestrator
    workflow:
      nodes:
        - id: impl
          order: 1
          name: 编码实现
          kind: task
          agent: zf.core/worker
  - id: end
    order: 3
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: clarify
  - id: e2
    source: start
    source_output: next
    target: dev
  - id: e3
    source: clarify
    source_output: next
    target: end
  - id: e4
    source: dev
    source_output: next
    target: end
"#
}

#[tokio::test]
async fn interrupt_flow_stops_idle_orchestrator_with_running_children_and_nested_subworkflow() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("stop_flow.db")).unwrap();
    let engine = WorkflowEngine::new("ws-stop", "Stop", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-stop-idle-orch";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_stop_flow");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("stop-idle-orch-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-stop",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    let clarify_r = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    let dev_r = orch
        .dispatch_node_async(
            flow_id,
            "dev",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    let impl_r = orch
        .dispatch_node_async(
            flow_id,
            "dev/impl",
            "[SIM:STALL]",
            Some(&dev_r.run_id),
            "dev",
            None,
        )
        .unwrap();

    // 顶层编排器此时并未运行，但存在运行中的子节点与嵌套子工作流子节点
    assert!(!orch.is_orchestrator_running(flow_id));
    assert!(orch.is_flow_busy(flow_id));
    let active = orch.active_node_keys(flow_id);
    assert!(active.contains(&"clarify".to_string()));
    assert!(active.contains(&"dev".to_string()));
    assert!(active.contains(&"dev/impl".to_string()));

    let interrupted = orch.interrupt_flow(flow_id).await.unwrap();
    assert!(interrupted.contains(&"clarify".to_string()));
    assert!(interrupted.contains(&"dev".to_string()));
    assert!(interrupted.contains(&"dev/impl".to_string()));
    assert!(orch.active_node_keys(flow_id).is_empty());
    assert!(!orch.is_flow_busy(flow_id));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");
    assert_ne!(store.get_node(flow_id, "start").unwrap().status, "interrupted");
    for nk in ["clarify", "dev", "dev/impl"] {
        assert_eq!(store.get_node(flow_id, nk).unwrap().status, "interrupted");
    }
    for rid in [&clarify_r.run_id, &dev_r.run_id, &impl_r.run_id] {
        assert_eq!(store.get_agent_session(rid).unwrap().status, "interrupted");
    }
    assert!(store.list_agent_messages(flow_id, None).unwrap().is_empty());
    assert!(store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap()
        .is_empty());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn interrupt_node_cascades_to_subworkflow_descendants() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("stop_sub.db")).unwrap();
    let engine = WorkflowEngine::new("ws-sub", "SubStop", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-stop-subworkflow";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_stop_sub");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("stop-sub-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-sub",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    let clarify_r = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    let dev_r = orch
        .dispatch_node_async(
            flow_id,
            "dev",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    let impl_r = orch
        .dispatch_node_async(
            flow_id,
            "dev/impl",
            "[SIM:STALL]",
            Some(&dev_r.run_id),
            "dev",
            None,
        )
        .unwrap();

    // 仅停止子工作流节点 dev，应级联停止 dev 与 dev/impl，而不影响同级兄弟 clarify
    let stopped_dev = orch.interrupt_node(flow_id, "dev").await.unwrap();
    assert_eq!(stopped_dev.status, "interrupted");

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(store.get_node(flow_id, "dev").unwrap().status, "interrupted");
    assert_eq!(store.get_node(flow_id, "dev/impl").unwrap().status, "interrupted");
    assert_eq!(store.get_agent_session(&dev_r.run_id).unwrap().status, "interrupted");
    assert_eq!(store.get_agent_session(&impl_r.run_id).unwrap().status, "interrupted");

    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "running");
    assert!(orch.active_node_keys(flow_id) == vec!["clarify".to_string()]);
    assert_ne!(
        store.get_agent_session(&clarify_r.run_id).unwrap().status,
        "interrupted"
    );

    // 清理同级运行中节点
    let _ = orch.interrupt_flow(flow_id).await.unwrap();

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn interrupt_flow_immediately_after_async_dispatch_cancels_booting_child() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("stop_boot.db")).unwrap();
    let engine = WorkflowEngine::new("ws-boot", "BootStop", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-stop-booting";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_stop_boot");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("stop-boot-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-boot",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    // 不等待 sleep，dispatch_node_async 返回后必须立即可见且可被立即取消
    assert!(orch.active_node_keys(flow_id).contains(&"clarify".to_string()));
    assert!(orch.is_flow_busy(flow_id));

    let _ = orch.interrupt_flow(flow_id).await.unwrap();
    assert!(orch.active_node_keys(flow_id).is_empty());

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "interrupted");
    assert_eq!(
        store.get_agent_session(&receipt.run_id).unwrap().status,
        "interrupted"
    );
    assert!(orch.active_node_keys(flow_id).is_empty());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn feature_delivery_dev_tasks_inherits_orchestrator_runtime_and_recovers_legacy_invalid_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("fd_dev_tasks.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-fd-rt", "FdRt", dir.path(), &root, store.clone()).unwrap();

    let pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/feature-delivery");
    let raw_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "flow-fd-dev-tasks-rt";
    engine
        .start_flow(flow_id, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();

    // 1. 建流时 dev-tasks 不得被写入失效默认 runtime，且保持工作流定义的编排 Agent
    let dt_init = store.get_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(dt_init.runtime_id, None);
    assert_eq!(dt_init.agent_id.as_deref(), Some("zf.core/orchestrator"));

    // 模拟前置节点均已通过，使 dev-tasks 就绪
    for key in ["clarify", "design", "task-split"] {
        let mut n = store.get_node(flow_id, key).unwrap();
        n.status = "completed".into();
        n.active_output = Some("next".into());
        store.upsert_node(&n).unwrap();
    }
    let mut dt = store.get_node(flow_id, "dev-tasks").unwrap();
    dt.status = "ready".into();
    // 模拟旧版库中遗留了已不存在的运行时标识
    dt.runtime_id = Some("nonexistent-legacy-rt".into());
    store.upsert_node(&dt).unwrap();

    let zpf_dir = dir.path().join("zpf_fd_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("fd-rt-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-fd-rt",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    // 顶层总编排会话运行在 stub 上；派发 dev-tasks 时必须自动忽略失效历史 runtime 并继承总编排运行时
    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "dev-tasks",
            "[SIM:AGENT_SEND:$PARENT:-:已收到 dev-tasks 编排上下文]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    assert_eq!(receipt.runtime_id, "stub");

    wait_until("dev-tasks sub-orchestrator finished on inherited runtime", || {
        store
            .get_agent_session(&receipt.run_id)
            .is_ok_and(|s| s.status == "completed")
    })
    .await;

    let final_sess = store.get_agent_session(&receipt.run_id).unwrap();
    assert_eq!(final_sess.status, "completed");
    assert_eq!(final_sess.runtime_id, "stub");

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn agent_turn_completion_emits_turn_end_and_idle_flow_updated() {
    use std::sync::Mutex as StdMutex;
    use zf_orchestrator::AgentStreamDelta;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("turn_end.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-te", "TurnEnd", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-turn-end-1";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_turn_end");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("turn-end-e2e");

    let flow_updated_count = Arc::new(StdMutex::new(0usize));
    let flow_updated_count_cb = Arc::clone(&flow_updated_count);

    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-te",
    )
    .with_flow_updated_callback(Arc::new(move |fid| {
        if fid == flow_id {
            *flow_updated_count_cb.lock().unwrap() += 1;
        }
    }));

    let deltas: Arc<StdMutex<Vec<AgentStreamDelta>>> = Arc::new(StdMutex::new(Vec::new()));
    let deltas_cb = Arc::clone(&deltas);
    let on_delta: zf_orchestrator::AgentDeltaCallback = Arc::new(move |d| {
        deltas_cb.lock().unwrap().push(d);
    });

    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(
            zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())
                .with_delta_callback(Arc::clone(&on_delta)),
        ),
    )
    .await
    .unwrap();

    // 1. 直接编排对话：Agent 主动回复结束后必须释放 busy 状态、发出 turn_end 并在之后触发 flow-updated
    let before_updates = *flow_updated_count.lock().unwrap();
    let _rec = orch
        .chat_with_orchestrator_opts(
            flow_id,
            "请暂停并等待我确认下一步方案",
            Some("stub"),
            Some("stub/v1"),
            None,
            Some(Arc::clone(&on_delta)),
        )
        .await
        .unwrap();

    assert!(
        !orch.is_orchestrator_running(flow_id),
        "编排回合结束后 is_orchestrator_running 必须回到 false"
    );
    assert!(
        orch.active_node_keys(flow_id).is_empty(),
        "无子节点运行时 active_node_keys 必须为空"
    );
    assert!(
        *flow_updated_count.lock().unwrap() > before_updates,
        "编排回合结束后必须触发 flow-updated 回调"
    );
    {
        let recorded = deltas.lock().unwrap();
        let orch_deltas: Vec<_> = recorded
            .iter()
            .filter(|d| d.channel == "orchestrator" || d.node_key == "_orchestrator")
            .collect();
        assert_eq!(
            orch_deltas.last().map(|d| d.role.as_str()),
            Some("turn_end"),
            "编排回合的最后一个 delta 必须是 turn_end，实际为: {:?}",
            orch_deltas.iter().map(|d| d.role.as_str()).collect::<Vec<_>>()
        );
    }

    // 2. 子节点派发完成并自动唤醒总编排回复后：子节点与总编排均应发出 turn_end 且全部回到空闲态
    deltas.lock().unwrap().clear();
    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();
    let _receipt = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "[SIM:AGENT_SEND:$PARENT:next:已整理问题，请确认]",
            Some(&orch_sess.run_id),
            "_orchestrator",
            Some(Arc::clone(&on_delta)),
        )
        .unwrap();

    wait_until("woken orchestrator turn finished and emitted turn_end", || {
        let recorded = deltas.lock().unwrap();
        let has_sub_end = recorded
            .iter()
            .any(|d| d.channel == "subagent" && d.node_key == "clarify" && d.role == "turn_end");
        let has_orch_end = recorded
            .iter()
            .any(|d| d.channel == "orchestrator" && d.role == "turn_end");
        has_sub_end
            && has_orch_end
            && !orch.is_orchestrator_running(flow_id)
            && orch.active_node_keys(flow_id).is_empty()
    })
    .await;

    assert!(!orch.is_orchestrator_running(flow_id));
    assert!(orch.active_node_keys(flow_id).is_empty());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn sub_orchestrator_expands_running_dev_tasks_and_recovers_legacy_zero_runtime() {
    use zf_contracts::ipc::IpcCommand;
    use zf_contracts::model::{ApprovalKind, ApprovalStatus, ApprovalVerdict};
    use zf_engine::RegisterArtifactParams;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("fd_suborch_expand.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-fd-exp", "FdExp", dir.path(), &root, store.clone()).unwrap();

    // 模拟历史工作区把 default_runtime 设成了已移除的 `zero`
    let mut ws = store.get_workspace("ws-fd-exp").unwrap().unwrap();
    ws.default_runtime = "zero".into();
    store.upsert_workspace(&ws).unwrap();

    let pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/feature-delivery");
    let raw_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "flow-fd-suborch-expand";
    engine
        .start_flow(flow_id, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();

    let stage = dir.path().join("stage_suborch");
    fs::create_dir_all(&stage).unwrap();
    for (node_key, art_name, body) in [
        (
            "clarify",
            "prd",
            "---\ntitle: PRD\nstatus: final\n---\n# PRD\n## 1. 背景与目标\nA\n## 2. 需求范围\nB\n## 3. 验收标准\nC\n",
        ),
        (
            "design",
            "tech-spec",
            "---\ntitle: Spec\nstatus: final\n---\n# Spec\n## 1. 架构概述\nA\n## 2. 模块与接口设计\nB\n## 3. 风险与验证策略\nC\n",
        ),
        (
            "task-split",
            "task-plan",
            "---\ntitle: Plan\n---\n# Plan\n## 1. 拆分策略\nS\n## 2. 子任务清单\n```zeroflow-plan\nschema: zeroflow-plan/v1\nsummary: 核心切片\ntasks:\n  - id: core-mod\n    title: 核心模块实现\n```\n",
        ),
    ] {
        engine.dispatch_node(flow_id, node_key).unwrap();
        let p = stage.join(format!("{node_key}.md"));
        fs::write(&p, body).unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key,
                artifact_name: art_name,
                from_path: Some(p),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();
        let art_key = format!("{node_key}.{art_name}");
        let apr = engine
            .request_artifact_review(flow_id, node_key, &art_key, None, None)
            .unwrap();
        engine
            .submit_approval(&apr.approval_id, ApprovalVerdict::Approve { summary: None, resolve_open_blockers: false })
            .unwrap();
        engine
            .report_node_completion(
                flow_id,
                node_key,
                "next",
                "评审通过",
                vec![art_key],
                serde_json::json!({}),
            )
            .unwrap();
        engine.complete_node(flow_id, node_key).unwrap();
    }

    // 模拟 dev-tasks 卡在 running + attempt 4 + 遗留 zero runtime 且无动态子节点
    let mut dt = store.get_node(flow_id, "dev-tasks").unwrap();
    dt.status = "running".into();
    dt.attempts = 4;
    dt.runtime_id = Some("zero".into());
    store.upsert_node(&dt).unwrap();

    let zpf_dir = dir.path().join("zpf_fd_exp");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("fd-suborch-exp");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-fd-exp",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    // 总编排会话运行在 stub 上；派发 dev-tasks 子编排并调用 zf_dynamic_expand(target="dev-tasks")
    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();
    let expand_cmd = serde_json::to_string(&IpcCommand::DynamicExpand {
        target: "dev-tasks".into(),
        wait_for_approval: true,
        items: None,
        edges: None,
    })
    .unwrap();
    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "dev-tasks",
            &format!("[SIM:IPC:{expand_cmd}]"),
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    assert_eq!(receipt.runtime_id, "stub");

    // 等待子编排通过 IPC 触发动态展开并创建待审批的 PlanGate
    wait_until("dev-tasks created pending PlanGate approval", || {
        store.list_approvals(flow_id).is_ok_and(|list| {
            list.iter()
                .any(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        })
    })
    .await;

    let gate = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(&gate.approval_id, ApprovalVerdict::Approve { summary: None, resolve_open_blockers: false })
        .unwrap();

    // 计划审批通过后子图已完整实例化；由于本仿真脚本未继续派发 dev-tasks/core-mod，
    // 子编排无活跃子节点且未调用 zf node finish：经 3 次续跑提醒后以 incomplete_exit 上报父级，绝不误报 completed
    wait_until("dev-tasks sub-orchestrator settled in incomplete_exit", || {
        let sess_done = store
            .get_agent_session(&receipt.run_id)
            .is_ok_and(|s| s.status == "incomplete_exit" && s.parent_notified);
        let escalated = store
            .list_agent_messages(flow_id, Some(&receipt.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "incomplete_exit"
                    && m.to_run_id == orch_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            });
        sess_done && escalated
    })
    .await;

    assert!(store.get_node(flow_id, "dev-tasks/core-mod").is_ok());
    assert!(store.get_node(flow_id, "dev-tasks/core-mod/implement").is_ok());
    assert!(store.get_node(flow_id, "dev-tasks/core-mod/self-verify").is_ok());
    let dev_tasks_msgs = store
        .list_agent_messages(flow_id, Some(&receipt.run_id))
        .unwrap();
    assert!(
        !dev_tasks_msgs.iter().any(|m| m.kind == "auto_completion"),
        "子工作流尚未收敛时不得向父级发送 auto_completion"
    );
    assert_eq!(
        dev_tasks_msgs
            .iter()
            .filter(|m| m.kind == "auto_finish_nudge")
            .count(),
        3,
        "无活跃子节点且未调用 zf node finish 时应触发恰好 3 次续跑提醒"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn stopped_orchestrator_rejects_late_child_dispatch_and_flow_is_not_busy_after_turn_ends() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("stop_guard.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-sg", "StopGuard", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-stop-guard-1";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_stop_guard");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("stop-late-dispatch-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-sg",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let orch_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 1. 子节点正常结束单轮对话但尚未被父编排 complete_node：DB 仍为 running，但 is_flow_busy 必须为 false
    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "clarify",
            "完成第一轮调研，等待总编排确认",
            Some(&orch_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    wait_until("clarify session exited cleanly after nudge", || {
        store
            .get_agent_session(&receipt.run_id)
            .is_ok_and(|s| matches!(s.status.as_str(), "completed" | "incomplete_exit"))
            && orch.active_node_keys(flow_id).is_empty()
    })
    .await;

    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "running");
    assert!(
        !orch.is_flow_busy(flow_id),
        "所有活跃会话结束后 is_flow_busy 不得因 DB node.status==running 误报为忙碌"
    );

    // 2. 总编排会话已被停止（interrupted）后，迟到的子节点派发/唤醒请求必须被直接拒绝
    let _ = store.update_agent_session_status(
        &orch_sess.run_id,
        "interrupted",
        Some("用户手动停止"),
        Some("2026-12-06T00:00:00Z"),
    );
    let late_dispatch = orch.dispatch_node_async(
        flow_id,
        "dev-tasks",
        "[SIM:STALL]",
        Some(&orch_sess.run_id),
        "_orchestrator",
        None,
    );
    assert!(
        matches!(late_dispatch, Err(OrchestratorError::Watchdog(WatchdogError::Cancelled))),
        "已停止父编排发出的迟到 dispatch 必须返回 Cancelled，实际: {:?}",
        late_dispatch
    );
    let late_resume = orch.resume_node_async(
        flow_id,
        "clarify",
        None,
        Some("[SIM:STALL]"),
        Some(&orch_sess.run_id),
        "_orchestrator",
        None,
    );
    assert!(
        matches!(late_resume, Err(OrchestratorError::Watchdog(WatchdogError::Cancelled))),
        "已停止父编排发出的迟到 resume 必须返回 Cancelled，实际: {:?}",
        late_resume
    );
    assert!(orch.active_node_keys(flow_id).is_empty());

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证多级嵌套子编排（root -> dev-tasks -> dev-tasks/mod-a -> dev-tasks/mod-a/implement）：
/// 1. 各级子编排派发子节点后结束自身回合时，进入 `waiting_children`（`finished_at == None`），绝不向父级发送任何消息；
/// 2. 外层 `dev-tasks` 能穿透处于 `waiting_children` 的 `dev-tasks/mod-a` 识别在途孙节点，同样保持 `waiting_children`；
/// 3. 对处于 `waiting_children` 的子编排执行 `interrupt_node`，可干净级联中止整棵子树且仍不唤醒顶层总编排。
#[tokio::test]
async fn sub_orchestrator_waits_for_children_without_notifying_parent_and_supports_multilevel_nesting() {
    use zf_contracts::ipc::{DynamicSplitItem, IpcCommand};

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("sub_orch_wait_nested.db")).unwrap();
    let engine = WorkflowEngine::new("ws-wait-nest", "WaitNest", dir.path(), &root, store.clone())
        .unwrap();

    let fd_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/feature-delivery");
    let raw_fd = fs::read_to_string(fd_pkg_dir.join("workflow.zf.yaml")).unwrap();
    let fd_stub = raw_fd.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );
    let flow_id = "flow-sub-orch-nested-wait";
    engine
        .start_flow(flow_id, &fd_stub, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &fd_pkg_dir).unwrap();

    // 将 dev-tasks 置为 ready 并裂化出一个子工作流 dev-tasks/mod-a（含 implement / self-verify / end）
    let mut dt = store.get_node(flow_id, "dev-tasks").unwrap();
    dt.status = "ready".into();
    store.upsert_node(&dt).unwrap();
    engine
        .dynamic_split_node(
            flow_id,
            "dev-tasks",
            vec![DynamicSplitItem {
                id: "mod-a".into(),
                title: "模块 A".into(),
                brief: None,
                agent: None,
                runtime: Some("stub".into()),
                model: Some("stub/v1".into()),
                depends_on: Vec::new(),
                inputs: Default::default(),
                ..Default::default()
            }],
            Vec::new(),
        )
        .unwrap();
    // 准备顶层可派发 dev-tasks（重新设为 ready 让 dispatch_node_async 正常驱动）
    let mut dt_ready = store.get_node(flow_id, "dev-tasks").unwrap();
    dt_ready.status = "ready".into();
    store.upsert_node(&dt_ready).unwrap();

    let zpf_dir = dir.path().join("zpf_wait_nest");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("sub-orch-nested-wait-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-wait-nest",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 构造三层异步派发链路：
    // dev-tasks 派发 dev-tasks/mod-a；dev-tasks/mod-a 派发长运行子节点 dev-tasks/mod-a/implement（[SIM:STALL]）
    let dispatch_impl = serde_json::to_string(&IpcCommand::DispatchRun {
        target: "dev-tasks/mod-a/implement".into(),
        brief: "[SIM:STALL]".into(),
    })
    .unwrap();
    let dispatch_mod_a = serde_json::to_string(&IpcCommand::DispatchRun {
        target: "dev-tasks/mod-a".into(),
        brief: format!("[SIM:IPC:{dispatch_impl}]"),
    })
    .unwrap();

    let dev_tasks_r = orch
        .dispatch_node_async(
            flow_id,
            "dev-tasks",
            &format!("[SIM:IPC:{dispatch_mod_a}]"),
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    // 等待两级子编排均结束自身回合进入 waiting_children，同时孙节点 implement 仍在 running
    wait_until("both dev-tasks and dev-tasks/mod-a enter waiting_children", || {
        let sessions = store.list_agent_sessions(flow_id).unwrap_or_default();
        let dt_ok = sessions
            .iter()
            .any(|s| s.run_id == dev_tasks_r.run_id && s.status == "waiting_children");
        let mod_a_ok = sessions
            .iter()
            .any(|s| s.node_key == "dev-tasks/mod-a" && s.status == "waiting_children");
        let impl_ok = sessions
            .iter()
            .any(|s| s.node_key == "dev-tasks/mod-a/implement" && s.status == "running");
        dt_ok && mod_a_ok && impl_ok
    })
    .await;

    // 稍作等待，确认期间绝对不会触发任何自动完成/停滞消息给父级或总编排
    tokio::time::sleep(Duration::from_millis(250)).await;
    let dt_sess = store.get_agent_session(&dev_tasks_r.run_id).unwrap();
    assert_eq!(dt_sess.status, "waiting_children");
    assert!(dt_sess.finished_at.is_none());
    assert!(!dt_sess.parent_notified);

    let mod_a_sess = store
        .latest_agent_session_for_node(flow_id, "dev-tasks/mod-a")
        .unwrap()
        .unwrap();
    assert_eq!(mod_a_sess.status, "waiting_children");
    assert!(mod_a_sess.finished_at.is_none());
    assert!(!mod_a_sess.parent_notified);

    let all_msgs = store.list_agent_messages(flow_id, None).unwrap();
    assert!(
        all_msgs.is_empty(),
        "各级子编排等待子节点期间不应产生任何自动通知消息，实际: {:?}",
        all_msgs.iter().map(|m| (&m.kind, &m.from_node_key, &m.to_node_key)).collect::<Vec<_>>()
    );
    assert!(
        store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .unwrap()
            .is_empty(),
        "顶层总编排不应被误唤醒"
    );

    // 停止处于 waiting_children 的外层子编排 dev-tasks，应级联中止整棵子树，
    // 并仅向顶层总编排发送 1 条 dev-tasks 的 node_blocked 通知（不产生逐级回环通知）
    let stopped = orch.interrupt_node(flow_id, "dev-tasks").await.unwrap();
    assert_eq!(stopped.status, "interrupted");
    tokio::time::sleep(Duration::from_millis(200)).await;
    for nk in ["dev-tasks", "dev-tasks/mod-a", "dev-tasks/mod-a/implement"] {
        assert_eq!(store.get_node(flow_id, nk).unwrap().status, "interrupted");
        let s = store.latest_agent_session_for_node(flow_id, nk).unwrap().unwrap();
        assert_eq!(s.status, "interrupted", "会话 {nk} 应被级联标记为 interrupted");
    }
    let block = store
        .get_node_block(flow_id, "dev-tasks")
        .unwrap()
        .expect("人工打断子编排必须写入 human 阻断标记");
    assert_eq!(block.source, "human");
    let blocked_msgs = store.list_agent_messages(flow_id, None).unwrap();
    assert_eq!(
        blocked_msgs.len(),
        1,
        "级联中止只应产生 1 条外层子编排的 node_blocked 通知，实际: {:?}",
        blocked_msgs.iter().map(|m| (&m.kind, &m.from_node_key, &m.to_node_key)).collect::<Vec<_>>()
    );
    let msg = &blocked_msgs[0];
    assert_eq!(msg.from_node_key, "dev-tasks");
    assert_eq!(msg.to_node_key, "_orchestrator");
    assert_eq!(msg.metadata["source"], "node_blocked");
    assert_eq!(msg.metadata["block_source"], "human");

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证子节点处于等待人类审批（`waiting_approval` / Pending 审批单）时，
/// 子编排结束回合后保持 `waiting_children` 且不向父级发送误报。
#[tokio::test]
async fn sub_orchestrator_waits_when_child_has_pending_approval() {
    use zf_contracts::model::{ApprovalKind, ApprovalPayload};
    use zf_store::AgentSessionRecord;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("sub_orch_child_apr.db")).unwrap();
    let engine = WorkflowEngine::new("ws-child-apr", "ChildApr", dir.path(), &root, store.clone())
        .unwrap();

    let hotfix_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/hotfix-triage");
    let raw_hotfix = fs::read_to_string(hotfix_pkg_dir.join("workflow.zf.yaml")).unwrap();
    let hotfix_stub = raw_hotfix.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );
    let flow_id = "flow-sub-orch-child-apr";
    engine
        .start_flow(flow_id, &hotfix_stub, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &hotfix_pkg_dir).unwrap();

    let mut fc = store.get_node(flow_id, "fix-cycle").unwrap();
    fc.status = "ready".into();
    store.upsert_node(&fc).unwrap();

    let zpf_dir = dir.path().join("zpf_child_apr");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("sub-orch-child-apr-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-child-apr",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 预置子节点 fix-cycle/patch 处于等待人类审批态（会话 waiting_approval + Pending 审批单）
    let mut patch_node = store.get_node(flow_id, "fix-cycle/patch").unwrap();
    patch_node.status = "waiting_for_approval".into();
    store.upsert_node(&patch_node).unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    store
        .upsert_agent_session(&AgentSessionRecord {
            run_id: "zfa-patch-apr".into(),
            flow_id: flow_id.into(),
            node_key: "fix-cycle/patch".into(),
            role: "executor".into(),
            title: patch_node.title.clone(),
            agent_id: patch_node.agent_id.clone(),
            runtime_id: "stub".into(),
            model_id: Some("stub/v1".into()),
            dispatched_by_run_id: None,
            dispatched_by_node_key: Some("fix-cycle".into()),
            dispatched_by_session_id: None,
            vendor_session_id: Some("stub-patch-apr".into()),
            status: "waiting_approval".into(),
            brief: "等待审批".into(),
            last_summary: None,
            parent_notified: false,
            attempt: 1,
            created_at: now.clone(),
            updated_at: now,
            finished_at: None,
        })
        .unwrap();
    engine
        .approvals()
        .create_approval(
            flow_id,
            "fix-cycle/patch",
            ApprovalKind::Question,
            ApprovalPayload::Question {
                questions: vec![],
                title: "确认修复方案".into(),
                prompt: "是否兼容旧版客户端？".into(),
                fields: Vec::new(),
            },
            Some("stub-patch-apr"),
        )
        .unwrap();

    // 派发 fix-cycle 子编排并让其直接结束本回合
    let fc_r = orch
        .dispatch_node_async(
            flow_id,
            "fix-cycle",
            "检查子节点状态后等待审批完成",
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    wait_until("fix-cycle enters waiting_children due to child pending approval", || {
        store
            .get_agent_session(&fc_r.run_id)
            .is_ok_and(|s| s.status == "waiting_children")
    })
    .await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    let fc_sess = store.get_agent_session(&fc_r.run_id).unwrap();
    assert_eq!(fc_sess.status, "waiting_children");
    assert!(!fc_sess.parent_notified);
    assert!(
        store.list_agent_messages(flow_id, None).unwrap().is_empty(),
        "子节点待审批期间子编排不得向父级发完成或停滞消息"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证子编排异常中止与无活跃子节点时的收口判定：
/// 1. 子编排运行时报错（`Failed`）仍立即向父级发送 `auto_failure`；
/// 2. 子工作流 `<scope>/end` 已完成且子交付件全齐，但子编排未调用 `zf node finish` 时，
///    经 3 次 `auto_finish_nudge` 提醒后仍以 `incomplete_exit` 上报父级（绝不自动判完成）。
#[tokio::test]
async fn sub_orchestrator_runtime_failure_sends_auto_failure_and_converged_fallback_auto_completes() {
    use zf_engine::RegisterArtifactParams;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("sub_orch_fail_conv.db")).unwrap();
    let engine = WorkflowEngine::new("ws-fail-conv", "FailConv", dir.path(), &root, store.clone())
        .unwrap();

    let hotfix_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/hotfix-triage");
    let raw_hotfix = fs::read_to_string(hotfix_pkg_dir.join("workflow.zf.yaml")).unwrap();
    let hotfix_stub = raw_hotfix.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );
    let flow_id = "flow-sub-orch-fail-conv";
    engine
        .start_flow(flow_id, &hotfix_stub, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &hotfix_pkg_dir).unwrap();

    let mut fc = store.get_node(flow_id, "fix-cycle").unwrap();
    fc.status = "ready".into();
    store.upsert_node(&fc).unwrap();

    let zpf_dir = dir.path().join("zpf_fail_conv");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("sub-orch-fail-conv-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-fail-conv",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 1. 运行时错误必须立即发 auto_failure 给父级
    let fail_r = orch
        .dispatch_node_async(
            flow_id,
            "fix-cycle",
            "[SIM:FAIL:子编排模型配额耗尽]",
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    wait_until("sub-orchestrator auto_failure delivered to root", || {
        store
            .list_agent_messages(flow_id, Some(&fail_r.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "auto_failure"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            })
    })
    .await;
    assert_eq!(store.get_agent_session(&fail_r.run_id).unwrap().status, "failed");

    // 2. 补齐全部内部交付件并收敛 fix-cycle/end，再唤醒子编排但不调用 zf_node_report -> 兜底发 auto_completion
    let patch_f = dir.path().join("fix.patch");
    fs::write(&patch_f, "diff --git a/a.rs b/a.rs\n+fn fixed() {}\n").unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "fix-cycle/patch",
            artifact_name: "fix-patch",
            from_path: Some(patch_f),
            from_git: false,
            registered_by: "developer",
        })
        .unwrap();
    let ver_f = dir.path().join("verify.md");
    fs::write(
        &ver_f,
        "---\ntitle: Verify\npassed: true\n---\n# Verify\n## 1. 自查结论\nOK\n## 2. 测试执行记录\nPASS\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "fix-cycle/self-review",
            artifact_name: "verify-report",
            from_path: Some(ver_f),
            from_git: false,
            registered_by: "reviewer",
        })
        .unwrap();
    for nk in ["fix-cycle/patch", "fix-cycle/self-review", "fix-cycle/end"] {
        let mut n = store.get_node(flow_id, nk).unwrap();
        n.status = "completed".into();
        n.active_output = Some("next".into());
        store.upsert_node(&n).unwrap();
    }
    let mut fc_run = store.get_node(flow_id, "fix-cycle").unwrap();
    fc_run.status = "running".into();
    store.upsert_node(&fc_run).unwrap();

    let resume_r = orch
        .resume_node_async(
            flow_id,
            "fix-cycle",
            Some(&fail_r.run_id),
            Some("确认内部已收敛（测试漏调 zf_node_report 时的兜底通知）"),
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    wait_until("converged sub-orchestrator sends incomplete_exit after nudge", || {
        let nudge_seen = store
            .list_agent_messages(flow_id, Some(&resume_r.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| m.kind == "auto_finish_nudge");
        let escalated = store
            .list_agent_messages(flow_id, Some(&resume_r.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "incomplete_exit"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            });
        nudge_seen && escalated
    })
    .await;
    assert_eq!(
        store.get_agent_session(&resume_r.run_id).unwrap().status,
        "incomplete_exit"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证子编排无活跃子节点时的收口判定，以及子节点人工停止后的静默暂停：
/// 1. 子编排未派发任何子节点且未调用 `zf node finish` 便退出 -> 触发恰好 3 次 `auto_finish_nudge` 续跑提醒；
/// 2. 提醒后仍未收口 -> 置为 `incomplete_exit` 并向父级发送恰好 1 次 `incomplete_exit`（绝非 `auto_completion`）；
/// 3. 当子节点处于人工中断（`interrupted`）时，子编排退出后静默落入 `idle`，不自唤醒也不打扰父级。
#[tokio::test]
async fn sub_orchestrator_quiescent_escalates_incomplete_exit_and_pauses_on_interrupted_child() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("sub_orch_incomplete.db")).unwrap();
    let engine = WorkflowEngine::new("ws-stall", "Stall", dir.path(), &root, store.clone())
        .unwrap();

    let hotfix_pkg_dir = root.join("crates/zf-orchestrator/tests/fixtures/hotfix-triage");
    let raw_hotfix = fs::read_to_string(hotfix_pkg_dir.join("workflow.zf.yaml")).unwrap();
    let hotfix_stub = raw_hotfix.replace(
        "orchestrator:\n  agent: zf.core/orchestrator",
        "orchestrator:\n  agent: zf.core/orchestrator\n  runtime: stub\n  model: stub/v1\nshared:\n  runtime: stub\n  model: stub/v1",
    );
    let flow_id = "flow-sub-orch-stall";
    engine
        .start_flow(flow_id, &hotfix_stub, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &hotfix_pkg_dir).unwrap();

    let mut fc = store.get_node(flow_id, "fix-cycle").unwrap();
    fc.status = "ready".into();
    store.upsert_node(&fc).unwrap();

    let zpf_dir = dir.path().join("zpf_stall");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("sub-orch-stall-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-stall",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 1. 子编排什么也不做就退出 -> 无活跃子节点且未调用 zf node finish -> 续跑提醒 1 次 -> 仍无完成标记则置 incomplete_exit 并上报父级
    let fc_r = orch
        .dispatch_node_async(
            flow_id,
            "fix-cycle",
            "仅输出说明文字，不派发子节点也不调用工具",
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    wait_until("sub-orchestrator settled in incomplete_exit and escalated", || {
        let sess_done = store
            .get_agent_session(&fc_r.run_id)
            .is_ok_and(|s| s.status == "incomplete_exit" && s.parent_notified);
        let escalated = store
            .list_agent_messages(flow_id, Some(&fc_r.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.kind == "incomplete_exit"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
            });
        sess_done && escalated
    })
    .await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    let msgs_phase1 = store
        .list_agent_messages(flow_id, Some(&fc_r.run_id))
        .unwrap();
    let nudge_count = msgs_phase1
        .iter()
        .filter(|m| m.kind == "auto_finish_nudge")
        .count();
    let incomplete_count = msgs_phase1
        .iter()
        .filter(|m| m.kind == "incomplete_exit")
        .count();
    let auto_comp_count = msgs_phase1
        .iter()
        .filter(|m| m.kind == "auto_completion")
        .count();
    assert_eq!(nudge_count, 3, "应恰好执行 3 次续跑提醒");
    assert_eq!(incomplete_count, 1, "应恰好发送 1 次 incomplete_exit 上报");
    assert_eq!(auto_comp_count, 0, "未收口子编排绝不得发送 auto_completion");
    assert!(
        store
            .get_agent_session(&fc_r.run_id)
            .unwrap()
            .finished_at
            .is_some()
    );

    // 2. 子节点被人工停止（interrupted）时，再次唤醒子编排并退出 -> 静默落入 idle，不再自唤醒也不发消息给父级
    let mut patch_node = store.get_node(flow_id, "fix-cycle/patch").unwrap();
    patch_node.status = "interrupted".into();
    store.upsert_node(&patch_node).unwrap();

    let _ = orch
        .resume_node_async(
            flow_id,
            "fix-cycle",
            Some(&fc_r.run_id),
            Some("检测到子节点已人工暂停，暂停等待人工恢复"),
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();

    wait_until("sub-orchestrator pauses in idle when child is interrupted", || {
        store
            .get_agent_session(&fc_r.run_id)
            .is_ok_and(|s| s.status == "idle")
    })
    .await;

    tokio::time::sleep(Duration::from_millis(200)).await;
    let msgs_phase2 = store
        .list_agent_messages(flow_id, Some(&fc_r.run_id))
        .unwrap();
    assert_eq!(
        msgs_phase2.len(),
        msgs_phase1.len(),
        "子节点人工暂停时子编排进入 idle，不得新增任何自检或父级消息"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 回归验证：当工作区默认配置为其他运行时与模型时，节点配置为「继承」（不显式覆写 runtime/model）
/// 必须精确继承当前发起会话（`_orchestrator`）的运行时与模型，而不会错误落到工作区默认模型。
#[tokio::test]
async fn task_node_with_inherited_runtime_uses_orchestrator_session_runtime_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("inherit-model.db")).unwrap();
    let engine = WorkflowEngine::new(
        "ws-inherit-model",
        "InheritModel",
        dir.path(),
        &root,
        store.clone(),
    )
    .unwrap();

    // 故意把工作区默认设为与发起会话不同的运行时和模型，验证节点继承自发起会话而非工作区默认
    let mut ws = store.get_workspace("ws-inherit-model").unwrap().unwrap();
    ws.default_runtime = "claude-code".into();
    ws.default_model = Some("ws-default-model".into());
    store.upsert_workspace(&ws).unwrap();

    let yaml = r#"
schema: zeroflow/v1
id: wf-inherit-session-model
name: 继承发起会话模型测试
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: task-a
    order: 1
    name: 继承节点
    kind: task
    depends_on: [start]
  - id: end
    order: 2
    name: 结束
    kind: end
    depends_on: [task-a]
"#;
    let flow_id = "flow-inherit-session-model";
    engine
        .start_flow(flow_id, yaml, serde_json::json!({}))
        .unwrap();

    let mut task_node = store.get_node(flow_id, "task-a").unwrap();
    task_node.status = "ready".into();
    store.upsert_node(&task_node).unwrap();

    let zpf_dir = dir.path().join("zpf-inherit-model");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("inherit-session-model-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-inherit-model",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    // 模拟用户在会话页选择 `stub` + `session-picked-model` 发起总编排对话
    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("session-picked-model"), None)
        .unwrap();

    // 派发未覆写 runtime/model 的普通 task 节点（使用 [SIM:AGENT_SEND] 汇报完成）
    let receipt = orch
        .dispatch_node_async(
            flow_id,
            "task-a",
            "[SIM:AGENT_SEND:$PARENT:-:执行继承验证已完成]",
            Some(&root_sess.run_id),
            "_orchestrator",
            None,
        )
        .unwrap();
    assert_eq!(receipt.runtime_id, "stub");
    assert_eq!(
        receipt.model_id.as_deref(),
        Some("session-picked-model"),
        "异步派发回执应立即继承发起会话模型"
    );

    wait_until("task-a finished on inherited session model", || {
        store
            .get_agent_session(&receipt.run_id)
            .is_ok_and(|s| s.finished_at.is_some())
    })
    .await;

    let final_sess = store.get_agent_session(&receipt.run_id).unwrap();
    assert_ne!(
        final_sess.status, "failed",
        "继承发起会话运行时执行不应失败，实际: {final_sess:?}"
    );
    assert_eq!(final_sess.runtime_id, "stub");
    assert_eq!(
        final_sess.model_id.as_deref(),
        Some("session-picked-model"),
        "节点实际执行的会话记录必须与发起会话使用同一模型"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

/// 验证 `zf node block` 全链路：
/// 1. 节点 Agent 主动上报阻断（环境问题等）→ 节点置为 `blocked`、写入 `node_blocks`（source=agent）并清除旧完成标记；
/// 2. 直接上级编排收到 `node_blocked` 通知（含阻断原因、严禁 accept、不反复重试），且不触发续跑提醒/`incomplete_exit`/`auto_failure`；
/// 3. `blocked` 状态下 `zf node finish` 与 `zf node accept` 均被拒绝；
/// 4. 阻断解除后 `zf dispatch resume` 可恢复执行并清除阻断标记。
#[tokio::test]
async fn node_block_reports_to_parent_rejects_completion_and_resumes_after_unblock() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-block", "BlockCheck", dir.path(), &root, store.clone()).unwrap();
    let wf_yaml = r#"
schema: zeroflow/v1
id: node-block-e2e
name: 节点阻断上报与恢复测试
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub
  model: stub/v1
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: work
    order: 1
    name: 环境巡检任务
    kind: task
    agent: zf.core/worker
    runtime: stub
    model: stub/v1
  - id: end
    order: 2
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: work
  - id: e2
    source: work
    source_output: next
    target: end
"#;
    let flow_id = "flow-node-block";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_block");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, &root).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("node-block-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-block",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();
    let root_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-block-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-block".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some(root_sess.run_id.clone()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    let block_reason = "缺少外部依赖 Redis 服务不可达";
    let disp_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::DispatchRun {
                target: "work".into(),
                brief: format!("[SIM:BLOCK:{block_reason}]"),
            },
        },
    )
    .await
    .unwrap();
    let run_id = match disp_resp {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("dispatch failed: {other:?}"),
    };

    wait_until("node_blocked notification delivered to parent orchestrator", || {
        store
            .get_node(flow_id, "work")
            .is_ok_and(|n| n.status == "blocked")
            && store
                .list_agent_messages(flow_id, Some(&run_id))
                .unwrap_or_default()
                .iter()
                .any(|m| {
                    m.to_run_id == root_sess.run_id
                        && m.metadata["source"] == "node_blocked"
                        && m.delivery_status == "delivered_resumed"
                })
    })
    .await;

    // 留出后台收尾时间，确认 blocked 不会触发 nudge / incomplete_exit / auto_failure，也不会被覆写为 failed
    tokio::time::sleep(Duration::from_millis(350)).await;
    let node = store.get_node(flow_id, "work").unwrap();
    assert_eq!(node.status, "blocked", "上报阻断后节点必须保持 blocked");
    let sess = store.get_agent_session(&run_id).unwrap();
    assert_eq!(sess.status, "blocked", "上报阻断后会话必须收口为 blocked");

    let block = store
        .get_node_block(flow_id, "work")
        .unwrap()
        .expect("zf node block 必须写入 node_blocks 阻断标记");
    assert_eq!(block.source, "agent");
    assert_eq!(block.reason, block_reason);
    assert_eq!(block.parent_orchestrator, "_orchestrator");

    let msgs = store.list_agent_messages(flow_id, None).unwrap();
    assert_eq!(msgs.len(), 1, "阻断后仅应有 1 条 node_blocked 通知，实际: {msgs:?}");
    let blocked_msg = &msgs[0];
    assert_eq!(blocked_msg.kind, "agent_message");
    assert_eq!(blocked_msg.from_node_key, "work");
    assert_eq!(blocked_msg.to_run_id, root_sess.run_id);
    assert_eq!(blocked_msg.metadata["source"], "node_blocked");
    assert_eq!(blocked_msg.metadata["exit_status"], "blocked");
    assert_eq!(blocked_msg.metadata["block_reason"], block_reason);
    assert_eq!(blocked_msg.metadata["block_source"], "agent");
    assert!(blocked_msg.content.contains(block_reason));
    assert!(blocked_msg.content.contains("严禁"));
    assert!(blocked_msg.content.contains("不要反复重试"));
    assert!(
        blocked_msg.content.contains(&format!(
            "zf dispatch resume --target work --session {run_id}"
        )),
        "阻断通知必须给出恢复命令，实际: {}",
        blocked_msg.content
    );
    assert!(!blocked_msg.content.contains("自动验收通过"));
    assert!(!blocked_msg.content.contains("zf dispatch complete"));
    assert!(
        !msgs.iter().any(|m| matches!(
            m.kind.as_str(),
            "auto_completion" | "auto_failure" | "incomplete_exit" | "auto_finish_nudge"
        )),
        "阻断会话不得触发续跑提醒/未收口退出/自动失败消息，实际: {msgs:?}"
    );

    // AgentInspect 应明确暴露 blocked 退出分类
    let inspect_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::AgentInspect {
                session: run_id.clone(),
            },
        },
    )
    .await
    .unwrap();
    match inspect_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["exit_status"], "blocked");
            assert_eq!(data["exit_status_label"], "任务阻断");
        }
        other => panic!("AgentInspect failed: {other:?}"),
    }

    let exec_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-block-work".into(),
            role: RunRole::Executor,
            workspace_id: "ws-block".into(),
            flow_id: flow_id.into(),
            node_key: Some("work".into()),
            agent_run_id: Some(run_id.clone()),
            parent_run_id: Some(root_sess.run_id.clone()),
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    // blocked 状态下 `zf node finish` 必须被拒绝
    let finish_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_tok.clone(),
            command: IpcCommand::NodeReport {
                output: "next".into(),
                summary: "误报完成".into(),
                artifacts: vec![],
                metadata: serde_json::json!({}),
                handoff: None,
            },
        },
    )
    .await
    .unwrap();
    match finish_resp {
        IpcResponse::Err { code, message } => {
            assert_eq!(code, "NODE_REPORT_FAILED");
            assert!(
                message.contains("blocked") && message.contains(block_reason),
                "finish 拒绝信息应说明阻断状态与原因，实际: {message}"
            );
        }
        other => panic!("blocked 节点调用 zf node finish 必须被拒绝: {other:?}"),
    }

    // blocked 状态下 `zf node accept` 也必须被拒绝
    let accept_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::NodeComplete {
                target: "work".into(),
                output: "next".into(),
                summary: Some("误判完成".into()),
                wait_for_review: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(accept_resp, IpcResponse::Err { .. }),
        "blocked 节点调用 zf node accept 必须被拒绝: {accept_resp:?}"
    );

    // 阻断解除后通过 zf dispatch resume 恢复执行并清除阻断标记
    let resume_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::DispatchResume {
                target: "work".into(),
                session_id: Some(run_id.clone()),
                message: Some("[SIM:REPORT:next:依赖已恢复，任务完成]".into()),
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(resume_resp, IpcResponse::Ok { .. }),
        "blocked 节点应支持 dispatch resume 恢复: {resume_resp:?}"
    );

    wait_until("resumed node reported completion", || {
        store
            .get_node_report(flow_id, "work")
            .is_ok_and(|r| r.is_some())
            && store
                .get_agent_session(&run_id)
                .is_ok_and(|s| s.status == "completed")
    })
    .await;

    assert!(
        store.get_node_block(flow_id, "work").unwrap().is_none(),
        "恢复执行后必须清除阻断标记"
    );
    let report = store.get_node_report(flow_id, "work").unwrap().unwrap();
    assert_eq!(report.output, "next");
    assert!(report.summary.contains("任务完成"));

    // 编排审阅后放行节点
    let accept_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok,
            command: IpcCommand::NodeComplete {
                target: "work".into(),
                output: "next".into(),
                summary: Some("阻断解除并验收通过".into()),
                wait_for_review: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(accept_resp, IpcResponse::Ok { .. }),
        "恢复后验收应成功: {accept_resp:?}"
    );
    assert_eq!(store.get_node(flow_id, "work").unwrap().status, "completed");

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn node_report_escalates_and_send_skips_when_parent_node_is_interrupted() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_host::send_ipc_request;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("interrupted_parent_report.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-esc", "Escalate", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-interrupted-parent-report";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_esc");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("interrupted-parent-report-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-esc",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 模拟生产事故状态：
    // 1. 子编排 `dev` 曾完成上一轮对话（agent_sessions.status = "completed"）
    // 2. 随后流程中断将 `dev` 节点标为 interrupted（node_instances.status = "interrupted"），但会话状态仍为 completed
    // 3. 子节点 `dev/impl` 之后被恢复运行，并在完成时调用 zf node finish
    let mut dev_node = store.get_node(flow_id, "dev").unwrap();
    dev_node.status = "interrupted".into();
    store.upsert_node(&dev_node).unwrap();

    let now = Utc::now().to_rfc3339();
    let dev_sess = zf_store::AgentSessionRecord {
        run_id: "zfa-dev-parent".into(),
        flow_id: flow_id.into(),
        node_key: "dev".into(),
        role: "sub_orchestrator".into(),
        title: "开发子流".into(),
        agent_id: Some("zf.core/orchestrator".into()),
        runtime_id: "stub".into(),
        model_id: Some("stub/v1".into()),
        dispatched_by_run_id: Some(root_sess.run_id.clone()),
        dispatched_by_node_key: Some("_orchestrator".into()),
        dispatched_by_session_id: root_sess.vendor_session_id.clone(),
        vendor_session_id: Some("stub-dev-sid".into()),
        status: "completed".into(),
        brief: "sub workflow".into(),
        last_summary: Some("等待重试".into()),
        parent_notified: true,
        attempt: 1,
        created_at: now.clone(),
        updated_at: now.clone(),
        finished_at: Some(now.clone()),
    };
    store.upsert_agent_session(&dev_sess).unwrap();

    let mut impl_node = store.get_node(flow_id, "dev/impl").unwrap();
    impl_node.status = "running".into();
    impl_node.attempts = 1;
    store.upsert_node(&impl_node).unwrap();

    let impl_sess = zf_store::AgentSessionRecord {
        run_id: "zfa-dev-impl".into(),
        flow_id: flow_id.into(),
        node_key: "dev/impl".into(),
        role: "executor".into(),
        title: "实现".into(),
        agent_id: Some("zf.core/worker".into()),
        runtime_id: "stub".into(),
        model_id: Some("stub/v1".into()),
        dispatched_by_run_id: Some(dev_sess.run_id.clone()),
        dispatched_by_node_key: Some("dev".into()),
        dispatched_by_session_id: dev_sess.vendor_session_id.clone(),
        vendor_session_id: Some("stub-impl-sid".into()),
        status: "running".into(),
        brief: "impl task".into(),
        last_summary: None,
        parent_notified: false,
        attempt: 1,
        created_at: now.clone(),
        updated_at: now.clone(),
        finished_at: None,
    };
    store.upsert_agent_session(&impl_sess).unwrap();

    let dev_items_before = store
        .list_transcript_items(flow_id, Some("subagent"), Some("dev"))
        .unwrap()
        .len();

    // 1. 直接向节点状态为 interrupted 的 `dev` 发普通消息：必须诚实标为 skipped_interrupted，不得写虚假通知或标 delivered_resumed
    let direct_sent = orch
        .send_agent_message(
            flow_id,
            Some(&impl_sess.run_id),
            "dev/impl",
            &dev_sess.run_id,
            "直接消息测试",
            None,
            Vec::new(),
            serde_json::json!({}),
            None,
        )
        .await
        .unwrap();

    wait_until("direct message marked skipped_interrupted", || {
        store
            .list_agent_messages(flow_id, Some(&dev_sess.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.message_id == direct_sent.message_id
                    && m.delivery_status == "skipped_interrupted"
                    && m.delivered_at.is_none()
            })
    })
    .await;
    assert_eq!(
        store
            .list_transcript_items(flow_id, Some("subagent"), Some("dev"))
            .unwrap()
            .len(),
        dev_items_before,
        "目标节点已 interrupted 时不应写入虚假送达通知"
    );

    // 2. 子节点 `dev/impl` 通过 zf node finish 上报完成：应自动向上转报给未停止的 `_orchestrator` 并成功唤醒
    let impl_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-impl-finish".into(),
            role: RunRole::Executor,
            workspace_id: "ws-esc".into(),
            flow_id: flow_id.into(),
            node_key: Some("dev/impl".into()),
            agent_run_id: Some(impl_sess.run_id.clone()),
            parent_run_id: Some(dev_sess.run_id.clone()),
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();
    let rep_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: impl_tok,
            command: IpcCommand::NodeReport {
                output: "next".into(),
                summary: "实现已完成并通过验证".into(),
                artifacts: Vec::new(),
                metadata: serde_json::json!({}),
                handoff: None,
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data } = rep_resp else {
        panic!("NodeReport 应成功: {rep_resp:?}");
    };
    assert_eq!(
        data.get("parent_run_id").and_then(|v| v.as_str()),
        Some(root_sess.run_id.as_str()),
        "直接父级节点已 interrupted 时应自动转报给未停止的上级编排"
    );

    wait_until("escalated node_report delivered to root orchestrator", || {
        let escalated = store
            .list_agent_messages(flow_id, Some(&root_sess.run_id))
            .unwrap_or_default()
            .iter()
            .any(|m| {
                m.from_node_key == "dev/impl"
                    && m.to_run_id == root_sess.run_id
                    && m.delivery_status == "delivered_resumed"
                    && m.content.contains("原直接父级 `dev` 当前处于 `interrupted` 状态")
            });
        let notified = store
            .get_agent_session(&impl_sess.run_id)
            .is_ok_and(|s| s.parent_notified);
        escalated && notified
    })
    .await;

    assert_eq!(
        store
            .list_transcript_items(flow_id, Some("subagent"), Some("dev"))
            .unwrap()
            .len(),
        dev_items_before,
        "已停止的直接父级不应收到未执行的虚假完成通知"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn cross_layer_resume_is_rejected_and_direct_parent_resume_succeeds() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{RunRole, RunTokenClaims};
    use zf_host::send_ipc_request;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("cross_layer_resume.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-clr", "CrossLayer", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-cross-layer-resume";
    engine
        .start_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();

    let zpf_dir = dir.path().join("zpf_clr");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("cross-layer-resume-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-clr",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    let root_sess = orch
        .ensure_root_orchestrator_session(flow_id, "stub", Some("stub/v1"), None)
        .unwrap();

    // 将 `dev` 和 `dev/impl` 都设置为 interrupted，模拟需要恢复的场景
    let mut dev_node = store.get_node(flow_id, "dev").unwrap();
    dev_node.status = "interrupted".into();
    dev_node.attempts = 1;
    store.upsert_node(&dev_node).unwrap();

    let mut impl_node = store.get_node(flow_id, "dev/impl").unwrap();
    impl_node.status = "interrupted".into();
    impl_node.attempts = 1;
    store.upsert_node(&impl_node).unwrap();

    let root_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-root-clr".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-clr".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some(root_sess.run_id.clone()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    // 1. 顶层总编排通过 IPC DispatchResume 跨层恢复 `dev/impl` -> 必须被 RBAC 拒绝
    let cross_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok.clone(),
            command: IpcCommand::DispatchResume {
                target: "dev/impl".into(),
                session_id: None,
                message: Some("尝试跨层恢复".into()),
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(cross_resp, IpcResponse::Err { .. }),
        "顶层总编排跨层恢复 dev/impl 必须被拒绝: {cross_resp:?}"
    );
    let impl_after_ipc = store.get_node(flow_id, "dev/impl").unwrap();
    assert_eq!(impl_after_ipc.status, "interrupted");
    assert_eq!(impl_after_ipc.attempts, 1);

    // 2. 直接调用 OrchestratorService::resume_node_async 跨层恢复 -> 也必须被拒绝且不修改状态
    let direct_err = orch.resume_node_async(
        flow_id,
        "dev/impl",
        None,
        Some("绕过 IPC 尝试跨层恢复"),
        Some(&root_sess.run_id),
        "_orchestrator",
        None,
    );
    assert!(
        direct_err.is_err(),
        "resume_node_async 也必须拒绝跨层恢复: {direct_err:?}"
    );
    let impl_after_api = store.get_node(flow_id, "dev/impl").unwrap();
    assert_eq!(impl_after_api.status, "interrupted");
    assert_eq!(impl_after_api.attempts, 1);

    // 3. 顶层总编排恢复直接子节点 `dev` -> 允许成功
    let dev_resume_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_tok,
            command: IpcCommand::DispatchResume {
                target: "dev".into(),
                session_id: None,
                message: Some("[SIM:STALL]".into()),
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: dev_data } = dev_resume_resp else {
        panic!("顶层总编排恢复直接子节点 dev 应成功: {dev_resume_resp:?}");
    };
    let dev_run_id = dev_data["run_id"].as_str().unwrap().to_string();

    // 4. `dev`（直接父级）通过 IPC DispatchResume 恢复 `dev/impl` -> 允许成功
    let dev_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-dev-clr".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-clr".into(),
            flow_id: flow_id.into(),
            node_key: Some("dev".into()),
            agent_run_id: Some(dev_run_id),
            parent_run_id: Some(root_sess.run_id),
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();
    let impl_resume_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: dev_tok,
            command: IpcCommand::DispatchResume {
                target: "dev/impl".into(),
                session_id: None,
                message: Some("[SIM:STALL]".into()),
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(impl_resume_resp, IpcResponse::Ok { .. }),
        "直接父级 dev 恢复 dev/impl 应成功: {impl_resume_resp:?}"
    );

    let _ = orch.interrupt_flow(flow_id).await;
    assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");
    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn interrupt_flow_pauses_flow_without_work_nodes_and_resumes_on_next_chat() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("pause_resume.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-pause", "PauseResume", dir.path(), &root, store.clone()).unwrap();
    let flow_id = "flow-pause-resume";
    engine
        .create_flow(flow_id, subworkflow_stop_test_yaml(), serde_json::json!({}))
        .unwrap();
    engine.begin_flow(flow_id).unwrap();
    assert_eq!(store.get_flow(flow_id).unwrap().status, "running");

    let zpf_dir = dir.path().join("zpf_pause_resume");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("pause-resume-e2e");
    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-pause",
    );
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(zf_orchestrator::OrchestratorIpcHandler::new(orch.clone())),
    )
    .await
    .unwrap();

    // 尚无任何业务节点派发（仅 start 节点处于 running）时停止会话
    let interrupted = orch.interrupt_flow(flow_id).await.unwrap();
    assert!(
        interrupted.is_empty(),
        "未派发业务节点时不应把 start 节点记为 interrupted: {interrupted:?}"
    );
    assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");
    assert_eq!(store.get_node(flow_id, "start").unwrap().status, "running");

    // 只读 /status 查询不得误将已暂停的工作流改回 running
    let _ = orch.chat_with_orchestrator(flow_id, "/status").await.unwrap();
    assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");

    // 发送普通指令后工作流自动恢复为 running
    let _ = orch
        .chat_with_orchestrator_opts(
            flow_id,
            "继续推进工作流",
            Some("stub"),
            Some("stub/v1"),
            None,
            None,
        )
        .await
        .unwrap();
    assert_eq!(store.get_flow(flow_id).unwrap().status, "running");

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

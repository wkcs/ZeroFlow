use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost};
use zf_orchestrator::{OrchestratorError, OrchestratorService, WatchdogError};
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

#[tokio::test]
async fn orchestrator_runs_zero_runtime_end_to_end_and_triggers_watchdog() {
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
  runtime: zero
  model: zero/deterministic-v1
shared:
  runtime: zero
  model: zero/deterministic-v1
  skills: [zf-artifact-protocol, zf-approval-protocol]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: builtins/agents/analyst.md
    artifacts:
      - name: prd
        type: markdown
        template: builtins/templates/prd.md
        path: review/prd.md
"#;
    let flow_id = "flow-orch-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, dir.path()).await.unwrap());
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
        .chat_with_orchestrator(flow_id, "请汇报当前工作流状态")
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

    // 2. 守卫验证：如果 Runtime 没登记必填交付件就试图结束，before_stop 必须阻断！
    let guard_err = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            "什么都不登记直接退出",
            Some("zero"),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(matches!(guard_err, OrchestratorError::GuardBlocked(_)));

    // 3. 看门狗验证：[SIM:STALL] 静默卡死应在短超时后被 SemanticInactivityTimeout 强杀
    let mut node_rec = store.get_node(flow_id, "clarify").unwrap();
    node_rec.status = "ready".into();
    store.upsert_node(&node_rec).unwrap();

    let stall_err = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some("zero"),
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        stall_err,
        OrchestratorError::Watchdog(WatchdogError::SemanticInactivityTimeout(_))
    ));

    // 4. 完整成功执行：Runtime 通过真实本地 IPC 登记 PRD 并完成节点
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
            Some("zero"),
            Duration::from_secs(5),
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

    // 校验编排会话退回功能（清除该消息及之后历史 + 清空 orchestrator_session_id）
    let orch_logs = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(orch_logs.len(), 2);
    let deleted = orch
        .revert_orchestrator_turn(flow_id, orch_logs[0].id)
        .await
        .unwrap();
    assert_eq!(deleted, 2);
    assert!(store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap()
        .is_empty());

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

    let raw_hotfix = fs::read_to_string(root.join("builtins/workflows/hotfix-triage.zf.yaml"))
        .expect("read hotfix-triage.zf.yaml");
    let hotfix_zero_yaml = raw_hotfix
        .replace("runtime: claude-code", "runtime: zero")
        .replace("runtime: codex", "runtime: zero")
        .replace("model: claude-sonnet-4-6", "model: zero/deterministic-v1")
        .replace("model: gpt-5.3-codex", "model: zero/deterministic-v1")
        .replace(
            "agent: builtins/agents/debugger.md",
            "agent: builtins/agents/debugger.md\n    runtime: zero\n    model: zero/deterministic-v1",
        )
        .replace(
            "agent: builtins/agents/tester.md",
            "agent: builtins/agents/tester.md\n    runtime: zero\n    model: zero/deterministic-v1",
        );

    let flow_id = "flow-hotfix-async";
    engine
        .start_flow(flow_id, &hotfix_zero_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_hier");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, dir.path()).await.unwrap());
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("hier-async-e2e");

    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer.clone(),
        &endpoint,
        "ws-hier",
    );
    let ipc_handler = Arc::new(
        OrchestratorIpcHandler::new(orch.clone())
            .with_node_inactivity_timeout(Duration::from_secs(15)),
    );
    let mut ipc_srv = start_ipc_server(endpoint.clone(), signer.clone(), ipc_handler)
        .await
        .unwrap();

    // 初始化顶层编排 Agent 会话（建立 run_id 与 vendor_session_id）
    let root_sess = orch
        .ensure_root_orchestrator_session(
            flow_id,
            "zero",
            Some("zero/deterministic-v1"),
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

    // 等待 repro 后台完成并由 ZeroFlow 自动向 root_run_id 发送完成通知且唤醒总编排
    wait_until("repro auto_completion delivered to root orchestrator", || {
        let msgs = store
            .list_agent_messages(flow_id, Some(&repro_run_id))
            .unwrap_or_default();
        msgs.iter().any(|m| {
            m.kind == "auto_completion"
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
    assert_eq!(repro_sess_after_first.dispatched_by_run_id.as_deref(), Some(root_run_id.as_str()));
    assert!(repro_sess_after_first.parent_notified);

    // 验证总编排对话记录中已收到自动完成通知（提示缺少 root-cause）并产生唤醒后的助手回复
    let orch_transcripts = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(orch_transcripts
        .iter()
        .any(|t| t.role == "system" && t.content.contains("repro.root-cause")));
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
    let auto_count = repro_msgs
        .iter()
        .filter(|m| m.kind == "auto_completion" && m.from_run_id.as_deref() == Some(repro_run_id.as_str()))
        .count();
    let proactive_count = repro_msgs
        .iter()
        .filter(|m| {
            m.kind == "agent_message"
                && m.from_run_id.as_deref() == Some(repro_run_id.as_str())
                && m.to_run_id == root_run_id
        })
        .count();
    assert_eq!(auto_count, 1, "第二轮节点主动发消息后，ZeroFlow 不应重复发送 auto_completion");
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
                "[SIM:REGISTER:test-report:{}]\n[SIM:AGENT_SEND:$PARENT:next:全量回归 42/42 通过]",
                test_report_draft.display()
            ),
        },
    )
    .await;
    let reg_run_id = match reg_dispatch {
        IpcResponse::Ok { data } => data["run_id"].as_str().unwrap().to_string(),
        other => panic!("DispatchRun regression failed: {other:?}"),
    };
    wait_until("regression completed and delivered message", || {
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
                    hot_wait_ms: None,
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
            },
        )
        .unwrap();
    let ask_res = ask_handle.await.unwrap();
    assert!(matches!(ask_res, IpcResponse::Approved { .. }));

    // 5b. 测试阻塞式 review_gate（NodeComplete wait_for_review=true 阻塞直到人类批准评审）
    let comp_ep = endpoint.clone();
    let comp_tok = root_orch_token.clone();
    let comp_handle = tokio::spawn(async move {
        send_ipc_request(
            &comp_ep,
            &IpcEnvelope {
                token: comp_tok,
                command: IpcCommand::NodeComplete {
                    target: "regression".into(),
                    output: "next".into(),
                    summary: Some("回归报告齐全，提交评审门禁".into()),
                    wait_for_review: true,
                },
            },
        )
        .await
        .unwrap()
    });

    wait_until("pending review_gate approval created", || {
        store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| a.kind == ApprovalKind::ArtifactReview && a.status == ApprovalStatus::Pending)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(!comp_handle.is_finished(), "命中 review_gate 时 NodeComplete 必须阻塞直到评审完成");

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
            },
        )
        .unwrap();

    let comp_res = comp_handle.await.unwrap();
    match comp_res {
        IpcResponse::Ok { data } => {
            assert_eq!(data["node"]["status"], "completed");
            assert_eq!(data["waiting_review"], false);
            assert_eq!(data["review"]["verdict"]["verdict"], "approve");
        }
        other => panic!("Blocking review_gate NodeComplete failed: {other:?}"),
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
async fn manual_node_interrupt_does_not_wake_orchestrator_or_retry() {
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
  agent: builtins/agents/orchestrator.md
  runtime: zero
  model: zero/deterministic-v1
shared:
  runtime: zero
  model: zero/deterministic-v1
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: builtins/agents/analyst.md
    artifacts:
      - name: prd
        type: markdown
        template: builtins/templates/prd.md
        path: review/prd.md
"#;
    let flow_id = "flow-stop-guard-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, &root).await.unwrap());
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
        .ensure_root_orchestrator_session(flow_id, "zero", Some("zero/deterministic-v1"), None)
        .unwrap();

    // 1. 测试：即使 IPC 调用方传入极短 hot_wait_ms（如 20ms），审批中心仍始终阻塞且绝不返回 Suspended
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
    let ask_task = tokio::spawn(async move {
        send_ipc_request(
            &ep_c,
            &IpcEnvelope {
                token: node_tok,
                command: IpcCommand::Ask {
                    payload: ApprovalPayload::Question {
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
                    hot_wait_ms: Some(20),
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
    // 超过 20ms 许多倍（120ms），仍必须处于阻塞状态而未返回 Suspended
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !ask_task.is_finished(),
        "审批工具绝不能因 hot_wait_ms 超时返回 Suspended"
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
            Duration::from_secs(30),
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

    // 留出充足时间让后台任务收尾，验证状态保持 interrupted 且编排 Agent 未被唤醒
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "interrupted");
    assert_eq!(
        store.get_agent_session(&receipt.run_id).unwrap().status,
        "interrupted"
    );
    let msgs = store.list_agent_messages(flow_id, None).unwrap();
    assert!(
        msgs.is_empty(),
        "人工停止节点后绝不应向编排 Agent 发送任何自动完成通知，实际消息: {msgs:?}"
    );
    let orch_transcripts = store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        orch_transcripts.is_empty(),
        "人工停止节点后绝不应唤醒编排 Agent，实际对话记录: {orch_transcripts:?}"
    );

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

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
    // 先将节点重置回 Ready 模拟下次重试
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

/// 全链路验证五步分层编排监督协议、子工作流专属编排 Agent、RBAC 隔离、
/// 交付件齐全性检查打回唤醒同一 Agent 会话、以及 `end` 打包归档 `.tar.zst`。
#[tokio::test]
async fn full_five_step_hierarchical_orchestration_and_archive_e2e() {
    use chrono::Utc;
    use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
    use zf_contracts::model::{ApprovalVerdict, RunRole, RunTokenClaims};
    use zf_host::send_ipc_request;
    use zf_orchestrator::OrchestratorIpcHandler;

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new("ws-hier", "Hier", dir.path(), &root, store.clone()).unwrap();

    // 加载预定义工作流 hotfix-triage.zf.yaml，并将全部节点与编排的 runtime/model 显式指定为内置确定性 ZeroRuntime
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

    let flow_id = "flow-hotfix-5step";
    engine
        .start_flow(flow_id, &hotfix_zero_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_hier");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, dir.path()).await.unwrap());
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("hier-5step-e2e");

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

    // 签发顶层总编排 Agent 令牌
    let root_orch_token = signer
        .sign(&RunTokenClaims {
            token_id: "tok-root-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-hier".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    let call_root = |cmd: IpcCommand| {
        let ep = endpoint.clone();
        let tok = root_orch_token.clone();
        async move {
            send_ipc_request(&ep, &IpcEnvelope { token: tok, command: cmd })
                .await
                .unwrap()
        }
    };

    // =========================================================================
    // 步骤 1 & 2a：总编排 Agent 进入 start 节点，调用 zf flow init 初始化状态并写入 README.md
    // =========================================================================
    let user_req = "修复登录接口在空密码提交时触发 500 空指针异常的紧急缺陷";
    let init_resp = call_root(IpcCommand::FlowInit {
        request: user_req.into(),
        inputs_json: Some(serde_json::json!({ "target_branch": "release/2.1" })),
        summary: Some("总编排已登记缺陷修复任务并进入根因复现阶段".into()),
    })
    .await;
    match init_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["status"], "running");
            let ready = data["ready_nodes"].as_array().unwrap();
            assert!(ready.iter().any(|v| v.as_str() == Some("repro")));
        }
        other => panic!("FlowInit failed: {other:?}"),
    }
    assert_eq!(store.get_node(flow_id, "start").unwrap().status, "completed");
    let readme_after_init = fs::read_to_string(engine.vault().flow_dir(flow_id).join("README.md"))
        .expect("README.md exists");
    assert!(readme_after_init.contains(user_req));
    assert!(readme_after_init.contains("release/2.1"));

    // =========================================================================
    // 步骤 2b & 3a：派发 repro 节点（首次未登记必填交付件），编排只检查齐全性并唤醒同一 Agent 会话打回
    // =========================================================================
    let repro_first = call_root(IpcCommand::DispatchRun {
        target: "repro".into(),
        brief: "先初步排查，但暂未登记 root-cause 就返回".into(),
    })
    .await;
    let session_id_1 = match repro_first {
        IpcResponse::Ok { data } => {
            assert_eq!(data["deliverable_check"]["complete"], false);
            let missing = data["deliverable_check"]["missing"].as_array().unwrap();
            assert!(missing.iter().any(|v| v.as_str() == Some("repro.root-cause")));
            assert_eq!(data["status"], "running");
            data["session_id"]
                .as_str()
                .expect("repro should bind session_id")
                .to_string()
        }
        other => panic!("DispatchRun repro first failed: {other:?}"),
    };

    // 编排唤醒同一个 repro 节点 Agent 会话（DispatchResume），节点登记交付件并调用 zf node report 上报出口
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

    let repro_resumed = call_root(IpcCommand::DispatchResume {
        target: "repro".into(),
        message: Some(format!(
            "[SIM:REGISTER:root-cause:{}]\n[SIM:REPORT:next:已完成根因复现与证据链定位]\n请补齐 root-cause 交付件并重新回报",
            root_cause_draft.display()
        )),
    })
    .await;
    match repro_resumed {
        IpcResponse::Ok { data } => {
            // 关键断言：必须唤醒完全相同的节点 Agent 会话！
            assert_eq!(data["session_id"].as_str(), Some(session_id_1.as_str()));
            assert_eq!(data["deliverable_check"]["complete"], true);
            assert_eq!(data["reported"]["output"], "next");
            assert_eq!(data["reported"]["parent_orchestrator"], "_orchestrator");
        }
        other => panic!("DispatchResume repro failed: {other:?}"),
    }

    // 编排调用 ArtifactVerify (completeness_only) 与 NodeComplete 更新 README.md 并路由到工作流节点 fix-cycle
    let verify_repro = call_root(IpcCommand::ArtifactVerify {
        target_node: Some("repro".into()),
        completeness_only: true,
    })
    .await;
    match verify_repro {
        IpcResponse::Ok { data } => assert_eq!(data["complete"], true),
        other => panic!("ArtifactVerify repro failed: {other:?}"),
    }

    let complete_repro = call_root(IpcCommand::NodeComplete {
        target: "repro".into(),
        output: "next".into(),
        summary: Some("repro 交付件齐全，路由至 fix-cycle 子工作流".into()),
    })
    .await;
    assert!(matches!(complete_repro, IpcResponse::Ok { .. }));
    assert_eq!(store.get_node(flow_id, "repro").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "fix-cycle").unwrap().status, "ready");

    // =========================================================================
    // 步骤 3c & 4：派发工作流节点 fix-cycle -> 由其专属子编排 Agent 编排内部节点
    // 验证：
    //   1) 子编排越权调用 FlowArchive 或跨作用域派发 regression 会被 RBAC FORBIDDEN 拒绝；
    //   2) 子编排正常编排 fix-cycle/patch -> fix-cycle/self-review；
    //   3) 内部节点仅向直接上级 fix-cycle 回报，子编排仅向直接上级 _orchestrator 回报。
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
    let sub_orch_script = [
        // 1) 越权探测：子编排禁止归档顶层流
        sim_ipc(IpcCommand::FlowArchive {
            summary: Some("越权尝试归档".into()),
            out_path: None,
        }),
        // 2) 越权探测：子编排禁止派发作用域之外的 regression 节点
        sim_ipc(IpcCommand::DispatchRun {
            target: "regression".into(),
            brief: "越权派发外部节点".into(),
        }),
        // 3) 作用域内正常初始化子工作流
        sim_ipc(IpcCommand::FlowInit {
            request: "执行空密码 500 缺陷的最小化 TDD 修复与自审".into(),
            inputs_json: None,
            summary: Some("子编排已初始化 fix-cycle".into()),
        }),
        // 4) 派发内部节点 fix-cycle/patch
        sim_ipc(IpcCommand::DispatchRun {
            target: "fix-cycle/patch".into(),
            brief: format!(
                "[SIM:REGISTER:fix-patch:{}]\n[SIM:REPORT:next:已完成空密码修复补丁与单测]",
                patch_draft.display()
            ),
        }),
        // 5) 检查齐全并提交 fix-cycle/patch 完成
        sim_ipc(IpcCommand::ArtifactVerify {
            target_node: Some("fix-cycle/patch".into()),
            completeness_only: true,
        }),
        sim_ipc(IpcCommand::NodeComplete {
            target: "fix-cycle/patch".into(),
            output: "next".into(),
            summary: Some("补丁交付件齐全，路由至 self-review".into()),
        }),
        // 6) 派发内部节点 fix-cycle/self-review
        sim_ipc(IpcCommand::DispatchRun {
            target: "fix-cycle/self-review".into(),
            brief: format!(
                "[SIM:REGISTER:verify-report:{}]\n[SIM:REPORT:next:两阶段审查全部通过]",
                verify_draft.display()
            ),
        }),
        sim_ipc(IpcCommand::NodeComplete {
            target: "fix-cycle/self-review".into(),
            output: "next".into(),
            summary: Some("自审通过，进入子流结束节点".into()),
        }),
        // 7) 向直接上级总编排 Agent 回报，并收敛 fix-cycle/end
        sim_ipc(IpcCommand::NodeReport {
            output: "next".into(),
            summary: "fix-cycle 子工作流全部完成，交付补丁与审查报告".into(),
            artifacts: vec![
                "fix-cycle/patch.fix-patch".into(),
                "fix-cycle/self-review.verify-report".into(),
            ],
            metadata: serde_json::json!({ "scope": "fix-cycle" }),
        }),
        sim_ipc(IpcCommand::NodeComplete {
            target: "fix-cycle/end".into(),
            output: "next".into(),
            summary: Some("fix-cycle 子流正常收敛".into()),
        }),
    ]
    .join("\n");

    let fix_cycle_resp = call_root(IpcCommand::DispatchRun {
        target: "fix-cycle".into(),
        brief: sub_orch_script,
    })
    .await;
    match fix_cycle_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["kind"], "workflow");
            assert_eq!(data["parent_orchestrator"], "_orchestrator");
            assert_eq!(data["reported"]["output"], "next");
            assert_eq!(data["reported"]["parent_orchestrator"], "_orchestrator");
        }
        other => panic!("DispatchRun fix-cycle failed: {other:?}"),
    }

    // 断言子编排的越权调用均被 RBAC FORBIDDEN 拦截
    let sub_orch_logs = store
        .list_transcript_items(flow_id, Some("subagent"), Some("fix-cycle"))
        .unwrap();
    let forbidden_count = sub_orch_logs
        .iter()
        .filter(|l| l.role == "tool_result" && l.content.contains("[FORBIDDEN]"))
        .count();
    assert!(
        forbidden_count >= 2,
        "子编排两次越权操作均应被 FORBIDDEN 拦截，实际拦截次数={forbidden_count}"
    );

    // 断言层级汇报归属：内部节点只回报给 fix-cycle，子编排只回报给 _orchestrator
    let patch_rep = store
        .get_node_report(flow_id, "fix-cycle/patch")
        .unwrap()
        .expect("patch report exists");
    assert_eq!(patch_rep.parent_orchestrator, "fix-cycle");
    let review_rep = store
        .get_node_report(flow_id, "fix-cycle/self-review")
        .unwrap()
        .expect("self-review report exists");
    assert_eq!(review_rep.parent_orchestrator, "fix-cycle");
    let sub_rep = store
        .get_node_report(flow_id, "fix-cycle")
        .unwrap()
        .expect("fix-cycle report exists");
    assert_eq!(sub_rep.parent_orchestrator, "_orchestrator");

    // 顶层总编排幂等确认 fix-cycle 完成，验证下游 regression 已就绪
    let complete_fix = call_root(IpcCommand::NodeComplete {
        target: "fix-cycle".into(),
        output: "next".into(),
        summary: Some("子工作流已完成，路由至 regression".into()),
    })
    .await;
    assert!(matches!(complete_fix, IpcResponse::Ok { .. }));
    assert_eq!(store.get_node(flow_id, "fix-cycle").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "regression").unwrap().status, "ready");

    // =========================================================================
    // 步骤 5：执行 regression + 评审门禁 -> 检查上一节点产物 -> 归档并打包工作流
    // =========================================================================
    let test_report_draft = dir.path().join("regression.md");
    fs::write(
        &test_report_draft,
        "---\ntitle: 全量回归验收报告\npassed: true\n---\n\
         # 全量回归验收报告\n\n\
         ## 1. 集成测试摘要\n全量回归 42/42 用例全部通过，0 失败。\n\n\
         ## 2. 用例明细与归因\n包含空密码边界回归测试与登录主路径用例。\n",
    )
    .unwrap();

    let reg_resp = call_root(IpcCommand::DispatchRun {
        target: "regression".into(),
        brief: format!(
            "[SIM:REGISTER:test-report:{}]\n[SIM:REPORT:next:全量回归 42/42 通过]",
            test_report_draft.display()
        ),
    })
    .await;
    match reg_resp {
        IpcResponse::Ok { data } => {
            assert_eq!(data["deliverable_check"]["complete"], true);
            assert_eq!(data["reported"]["output"], "next");
        }
        other => panic!("DispatchRun regression failed: {other:?}"),
    }

    let reg_complete = call_root(IpcCommand::NodeComplete {
        target: "regression".into(),
        output: "next".into(),
        summary: Some("回归报告齐全，提交审批门禁".into()),
    })
    .await;
    assert!(matches!(reg_complete, IpcResponse::Ok { .. }));
    assert_eq!(
        store.get_node(flow_id, "regression").unwrap().status,
        "waiting_review"
    );

    // 审批列表查询 + 人工通过 review_gate
    let apr_list = call_root(IpcCommand::ApprovalList { pending_only: true }).await;
    let approval_id = match apr_list {
        IpcResponse::Ok { data } => data[0]["approval_id"]
            .as_str()
            .expect("pending review approval")
            .to_string(),
        other => panic!("ApprovalList failed: {other:?}"),
    };
    engine
        .submit_approval(
            &approval_id,
            ApprovalVerdict::Approve {
                summary: Some("回归验收通过，准予结束归档".into()),
            },
        )
        .unwrap();
    assert_eq!(store.get_node(flow_id, "regression").unwrap().status, "completed");
    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "ready");

    // 推进至 end 后，总编排检查上一节点产物齐全并打包归档工作流
    let final_check = call_root(IpcCommand::ArtifactVerify {
        target_node: Some("regression".into()),
        completeness_only: true,
    })
    .await;
    match final_check {
        IpcResponse::Ok { data } => assert_eq!(data["complete"], true),
        other => panic!("Final ArtifactVerify failed: {other:?}"),
    }

    let archive_resp = call_root(IpcCommand::FlowArchive {
        summary: Some("登录空密码 500 缺陷已彻底修复、评审通过并归档".into()),
        out_path: None,
    })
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

    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "completed");
    assert!(archive_path.exists(), "归档包 {:?} 应存在", archive_path);
    assert!(manifest_path.exists(), "归档清单 {:?} 应存在", manifest_path);

    // 解压校验 .tar.zst 归档内容完整性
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
    assert!(entry_paths.iter().any(|p| p.contains("root-cause")));
    assert!(entry_paths.iter().any(|p| p.contains("changes")));
    assert!(entry_paths.iter().any(|p| p.contains("review")));
    assert!(entry_paths.iter().any(|p| p.contains("regression")));

    // 校验最终 README.md 仅由 CLI/Core 维护且记录了原始请求与打包归档记录
    let final_readme = fs::read_to_string(engine.vault().flow_dir(flow_id).join("README.md"))
        .expect("final README.md");
    assert!(final_readme.contains(user_req));
    assert!(final_readme.contains("[已打包归档]"));

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

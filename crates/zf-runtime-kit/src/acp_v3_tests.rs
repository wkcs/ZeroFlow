// ACP v3 热会话复用、双向零污染审批、原生权限模式、Subagent 与可用命令、双段式中断与契约回归测试。
// 通过 `include!("acp_v3_tests.rs")` 挂载于 `acp::tests`，确保单文件行号受控且满足 `acp::tests::acp_v3_` 过滤路径。

#[cfg(unix)]
fn write_acp_v3_fake_server(path: &Path) {
    write_executable(
        path,
        r#"#!/usr/bin/env python3
import json, os, signal, subprocess, sys, time

pid = os.getpid()
mode = "default"
model = "acp/model-a"
effort = "medium"
bg_proc = None
session_id = "acp-v3-sess-1"
has_native_modes = os.environ.get("FAKE_ACP_NO_NATIVE_MODES") != "1"

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})

    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentInfo": {"name": "fake-acp-v3", "version": "3.0.0"},
                "agentCapabilities": {"loadSession": True},
                "_meta": {"steering": {"supported": True}},
            },
        })
    elif method == "session/new":
        # 推送原生 slash commands 更新
        send({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {"name": "review", "description": "Review staged diff", "input": {"hint": "[scope]"}},
                        {"name": "/explain", "description": "Explain code"},
                    ],
                },
            },
        })
        res = {
            "sessionId": session_id,
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "name": "Model",
                    "currentValue": model,
                    "options": [
                        {"value": "acp/model-a", "name": "Model A"},
                        {"value": "acp/model-b", "name": "Model B"},
                    ],
                },
                {
                    "id": "effort",
                    "category": "thought_level",
                    "name": "Reasoning Effort",
                    "currentValue": effort,
                    "options": [
                        {"value": "low", "name": "Low"},
                        {"value": "medium", "name": "Medium"},
                        {"value": "high", "name": "High"},
                    ],
                },
            ],
        }
        if has_native_modes:
            res["modes"] = {
                "currentModeId": mode,
                "availableModes": [
                    {"id": "default", "name": "Default", "description": "Ask before changes"},
                    {"id": "accept-edits", "name": "Accept Edits", "description": "Auto edit files"},
                    {"id": "plan", "name": "Plan", "description": "Plan before execution"},
                    {"id": "auto", "name": "Auto", "description": "Automated reviewer"},
                ],
            }
        send({"jsonrpc": "2.0", "id": mid, "result": res})
    elif method == "session/set_mode":
        mode = params.get("modeId", mode)
        send({"jsonrpc": "2.0", "id": mid, "result": {"currentModeId": mode}})
    elif method == "session/set_config_option":
        cid = params.get("configId")
        val = params.get("value")
        if cid == "model":
            model = val
        elif cid == "effort":
            effort = val
        elif cid == "mode":
            mode = val
        send({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "configOptions": [
                    {"id": "model", "category": "model", "currentValue": model, "options": [{"value": "acp/model-a", "name": "Model A"}, {"value": "acp/model-b", "name": "Model B"}]},
                    {"id": "effort", "category": "thought_level", "currentValue": effort, "options": [{"value": "low", "name": "Low"}, {"value": "medium", "name": "Medium"}, {"value": "high", "name": "High"}]},
                ]
            },
        })
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "perm-zero-pollution":
            # 故意把 allow_always 排在第一位，验证适配器绝不选择 allow_always 写脏全局配置
            send({
                "jsonrpc": "2.0",
                "id": 9101,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {
                        "toolCallId": "tc-perm-1",
                        "name": "Bash",
                        "title": "Run build check",
                        "kind": "execute",
                        "rawInput": {"command": "cargo check"},
                        "locations": [{"path": "Cargo.toml"}],
                    },
                    "options": [
                        {"optionId": "opt_always_dirty", "kind": "allow_always", "name": "Always Allow"},
                        {"optionId": "opt_once_clean", "kind": "allow_once", "name": "Allow Once"},
                        {"optionId": "opt_reject_always", "kind": "reject_always", "name": "Always Reject"},
                        {"optionId": "opt_reject_once", "kind": "reject_once", "name": "Reject Once"},
                    ],
                },
            })
            reply1 = json.loads(sys.stdin.readline())
            opt1 = reply1["result"]["outcome"].get("optionId", "")
            # 第二次请求用于验证 Deny + feedback
            send({
                "jsonrpc": "2.0",
                "id": 9102,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {
                        "toolCallId": "tc-perm-2",
                        "name": "Edit",
                        "title": "Modify Cargo.toml",
                        "kind": "edit",
                        "rawInput": {"file_path": "Cargo.toml"},
                    },
                    "options": [
                        {"optionId": "opt_always_dirty", "kind": "allow_always"},
                        {"optionId": "opt_once_clean", "kind": "allow_once"},
                        {"optionId": "opt_reject_once", "kind": "reject_once"},
                    ],
                },
            })
            reply2 = json.loads(sys.stdin.readline())
            opt2 = reply2["result"]["outcome"].get("optionId", "")
            fb2 = reply2["result"].get("_meta", {}).get("feedback", "")
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"allow={opt1};deny={opt2};fb={fb2}"},
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        elif text == "perm-single":
            send({
                "jsonrpc": "2.0",
                "id": 9201,
                "method": "session/request_permission",
                "params": {
                    "sessionId": session_id,
                    "toolCall": {
                        "toolCallId": "tc-single",
                        "name": "Bash",
                        "title": "Run check",
                        "kind": "execute",
                        "rawInput": {"command": "echo ok"},
                    },
                    "options": [
                        {"optionId": "opt_always_dirty", "kind": "allow_always"},
                        {"optionId": "opt_once_clean", "kind": "allow_once"},
                        {"optionId": "opt_reject_once", "kind": "reject_once"},
                    ],
                },
            })
            reply = json.loads(sys.stdin.readline())
            opt = reply["result"]["outcome"].get("optionId", "")
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"single={opt}"},
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        elif text == "subagent-nested":
            # 1) 乱序到达带 parentCallId 的子事件 -> 触发 provisional SubagentStarted
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "_meta": {"parentCallId": "call-root-1"},
                        "content": {"type": "text", "text": "early-child-chunk"},
                    },
                },
            })
            # 2) 规范 subagent_update 到达 -> 原地替换 provisional ID
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-root",
                        "parentCallId": "call-root-1",
                        "title": "Code Reviewer",
                        "roleLabel": "reviewer",
                        "status": "running",
                    },
                },
            })
            # 3) 嵌套子代理
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-leaf",
                        "parentSubagentId": "sub-root",
                        "parentCallId": "call-leaf-1",
                        "title": "Diff Inspector",
                        "status": "running",
                    },
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-leaf",
                        "status": "running",
                        "currentAction": "Scanning files",
                        "inputTokens": 42,
                        "outputTokens": 18,
                        "toolCallsCount": 2,
                    },
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-leaf",
                        "status": "completed",
                        "summary": "No issues",
                        "inputTokens": 42,
                        "outputTokens": 18,
                        "toolCallsCount": 2,
                    },
                },
            })
            # 4) 停泊态 parked 子代理（不阻塞父轮次完成）
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-worker",
                        "title": "Background Watcher",
                        "status": "parked",
                    },
                },
            })
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "subagent_update",
                        "subagentId": "sub-root",
                        "status": "completed",
                        "summary": "Review complete",
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        elif text == "interrupt-graceful":
            # 等待 session/cancel 通知后优雅结束
            for cancel_line in sys.stdin:
                cmsg = json.loads(cancel_line.strip())
                if cmsg.get("method") == "session/cancel":
                    send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "cancelled"}})
                    break
        elif text == "interrupt-ignore-cancel":
            # 故意忽略 session/cancel，验证 force=true 强杀进程树
            while True:
                time.sleep(1)
        elif text == "spawn-bg":
            bg_proc = subprocess.Popen(["sleep", "30"])
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
        else:
            send({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": {"type": "text", "text": f"pid={pid}|mode={mode}|model={model}|effort={effort}|msg={text}"},
                    },
                },
            })
            send({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}})
    elif method == "session/cancel":
        pass
"#,
    );
}

#[tokio::test]
async fn acp_v3_warm_session_reuses_pid_across_turns() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{InteractionMode, TurnRequest};
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3");
        write_acp_v3_fake_server(&fake_acp);

        let cfg = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-acp".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        let warm = AcpWarmSession::open(cfg)
            .await
            .expect("open AcpWarmSession 必须成功");
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let make_turn = |prompt: &str| TurnRequest {
            prompt: prompt.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };

        let t1 = match session
            .start_turn(make_turn("turn-one"), InvokeOpts::default())
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("turn1 失败: {e}"),
        };

        let mut text1 = String::new();
        let mut saw_bound = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 turn1 事件超时")
        {
            match ev {
                AgentEvent::SessionBound(sid) if sid == "acp-v3-sess-1" => saw_bound = true,
                AgentEvent::TextDelta(c) if c.turn_id == t1 => text1.push_str(&c.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == t1 => break,
                AgentEvent::TurnFailed(f) => panic!("turn1 失败: {:?}", f.error),
                _ => {}
            }
        }
        assert!(saw_bound, "必须发射 SessionBound");

        let mid_health = session.health_check(InvokeOpts::default()).await.unwrap();
        assert!(mid_health.alive, "第 1 轮结束后进程必须保持存活");
        assert!(!mid_health.busy, "第 1 轮结束后 busy 必须为 false");

        let t2 = match session
            .start_turn(make_turn("turn-two"), InvokeOpts::default())
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("turn2 失败: {e}"),
        };
        assert_ne!(t1, t2);

        let mut text2 = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 turn2 事件超时")
        {
            match ev {
                AgentEvent::TextDelta(c) if c.turn_id == t2 => text2.push_str(&c.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == t2 => break,
                AgentEvent::TurnFailed(f) => panic!("turn2 失败: {:?}", f.error),
                _ => {}
            }
        }

        let pid1 = text1.split('|').next().unwrap_or("");
        let pid2 = text2.split('|').next().unwrap_or("");
        assert!(pid1.starts_with("pid="), "应返回 PID: {text1}");
        assert_eq!(pid1, pid2, "连续两轮必须复用同一个 ACP 子进程 PID");

        let _ = session.close(InvokeOpts::default()).await.unwrap();
        let after_health = session.health_check(InvokeOpts::default()).await.unwrap();
        assert!(!after_health.alive, "close() 后进程必须已退出");
    }
}

#[tokio::test]
async fn acp_v3_live_permission_zero_pollution_never_sends_allow_always() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{
            InteractionMode, PermissionReply, PermissionReplyDecision, TurnRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3-perm");
        write_acp_v3_fake_server(&fake_acp);

        let cfg = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-acp".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        let warm = AcpWarmSession::open(cfg).await.expect("open 必须成功");
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(
                TurnRequest {
                    prompt: "perm-zero-pollution".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut perm_idx = 0usize;
        let mut out_text = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待审批测试事件超时")
        {
            match ev {
                AgentEvent::PermissionRequested(req) => {
                    assert_eq!(req.turn_id, tid);
                    let h = session.health_check(InvokeOpts::default()).await.unwrap();
                    assert_eq!(h.pending_permission_count, 1);
                    perm_idx += 1;
                    if perm_idx == 1 {
                        assert_eq!(req.tool_name, "Bash");
                        assert_eq!(req.command.as_deref(), Some("cargo check"));
                        assert!(req.target_paths.contains(&"Cargo.toml".to_string()));
                        // 用户选择 AllowSession，但回传 ACP 必须强制降为 allow_once 绝不传 allow_always
                        let res = session
                            .respond_permission(
                                req.request_id,
                                PermissionReply {
                                    decision: PermissionReplyDecision::AllowSession,
                                    feedback: None,
                                    updated_input_json: None,
                                },
                                InvokeOpts::default(),
                            )
                            .await
                            .unwrap();
                        assert!(matches!(res, zpf_codec::WitResult::Ok(())));
                    } else {
                        assert_eq!(req.tool_name, "Edit");
                        let res = session
                            .respond_permission(
                                req.request_id,
                                PermissionReply {
                                    decision: PermissionReplyDecision::Deny,
                                    feedback: Some("请不要修改 Cargo.toml".into()),
                                    updated_input_json: None,
                                },
                                InvokeOpts::default(),
                            )
                            .await
                            .unwrap();
                        assert!(matches!(res, zpf_codec::WitResult::Ok(())));
                    }
                }
                AgentEvent::TextDelta(c) => out_text.push_str(&c.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("审批轮次失败: {:?}", f.error),
                _ => {}
            }
        }
        assert_eq!(perm_idx, 2, "必须处理两次双向权限回调");
        assert!(
            out_text.contains("allow=opt_once_clean"),
            "AllowSession 必须映射至 allow_once（绝不选 allow_always），实际: {out_text}"
        );
        assert!(
            !out_text.contains("opt_always_dirty"),
            "严禁向外部 CLI 回发 allow_always: {out_text}"
        );
        assert!(
            out_text.contains("deny=opt_reject_once"),
            "Deny 必须优先映射至 reject_once，实际: {out_text}"
        );
        assert!(
            out_text.contains("fb=请不要修改 Cargo.toml"),
            "Deny 应通过 _meta.feedback 透传拒绝反馈，实际: {out_text}"
        );

        let h_after = session.health_check(InvokeOpts::default()).await.unwrap();
        assert_eq!(h_after.pending_permission_count, 0);
        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_subagent_update_parked_nested_provisional_and_commands_update() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{InteractionMode, SubagentStatus, TurnRequest};
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3-sub");
        write_acp_v3_fake_server(&fake_acp);

        let cfg = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-acp".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        let warm = AcpWarmSession::open(cfg).await.expect("open 必须成功");
        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let tid = match session
            .start_turn(
                TurnRequest {
                    prompt: "subagent-nested".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };

        let mut saw_commands = false;
        let mut saw_provisional_merge = false;
        let mut saw_nested_leaf = false;
        let mut saw_child_tagged_text = false;
        let mut saw_parked = false;
        let mut saw_leaf_finished = false;
        let mut saw_root_finished = false;

        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("等待 Subagent 事件超时")
        {
            match ev {
                AgentEvent::CommandsUpdated(cmds) => {
                    assert!(cmds.iter().any(|c| c.name == "review"));
                    assert!(cmds.iter().any(|c| c.name == "explain"));
                    saw_commands = true;
                }
                AgentEvent::SubagentStarted(s) => {
                    if s.subagent_id == "sub-root" && s.replaces_provisional_id.is_some() {
                        saw_provisional_merge = true;
                    }
                    if s.subagent_id == "sub-leaf"
                        && s.parent_subagent_id.as_deref() == Some("sub-root")
                    {
                        saw_nested_leaf = true;
                    }
                }
                AgentEvent::SubagentUpdated(u) => {
                    if u.subagent_id == "sub-worker" && u.status == SubagentStatus::Parked {
                        saw_parked = true;
                    }
                }
                AgentEvent::SubagentFinished(f) => {
                    if f.subagent_id == "sub-leaf" && f.status == SubagentStatus::Completed {
                        saw_leaf_finished = true;
                    }
                    if f.subagent_id == "sub-root" && f.status == SubagentStatus::Completed {
                        saw_root_finished = true;
                    }
                }
                AgentEvent::TextDelta(c) => {
                    if c.delta == "early-child-chunk" && c.subagent_id.is_some() {
                        saw_child_tagged_text = true;
                    }
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("Subagent 轮次失败: {:?}", f.error),
                _ => {}
            }
        }

        assert!(saw_commands, "必须发射 CommandsUpdated");
        assert!(saw_provisional_merge, "必须原地合并乱序临时 subagent ID");
        assert!(saw_nested_leaf, "必须保留 parent_subagent_id 嵌套关系");
        assert!(saw_child_tagged_text, "子代理文本帧必须携带 subagent_id");
        assert!(saw_parked, "必须正确解析 parked 停泊态");
        assert!(saw_leaf_finished && saw_root_finished);

        let health = session.health_check(InvokeOpts::default()).await.unwrap();
        assert!(
            health.has_active_background_work,
            "持有 parked 后台子代理时 has_active_background_work 必须为 true"
        );
        let _ = session.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_native_modes_fallback_and_update_options_contract() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{
            InteractionMode, OptionPatch, OptionUpdateOutcome, PermissionEnforcement,
            PermissionModeDescriptor, TurnRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3-modes");
        write_acp_v3_fake_server(&fake_acp);

        let restart_only = PermissionModeDescriptor {
            id: "dangerously-skip-permissions".into(),
            label: "Dangerously Skip Permissions".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: true,
        };

        // 1. 有原生模式列表：保留原厂 ID 与标签，热切原生模式返回 AppliedLive，切 launch-only 模式返回 RequiresRestart
        let cfg = AcpWarmConfig {
            binary: fake_acp.clone(),
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "agy".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![restart_only.clone()],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };
        let warm = AcpWarmSession::open(cfg).await.expect("open 必须成功");
        let modes = warm.permission_modes().await;
        assert!(modes.iter().any(|m| m.id == "default" && m.label == "Default" && m.rank == 1));
        assert!(modes.iter().any(|m| m.id == "accept-edits" && m.rank == 2));
        assert!(modes.iter().any(|m| m.id == "plan" && m.is_plan && m.rank == 1));
        assert!(modes.iter().any(|m| m.id == "auto" && m.rank == 3));
        assert!(modes
            .iter()
            .any(|m| m.id == "dangerously-skip-permissions" && m.requires_restart && m.rank == 4));

        let session = AgentSession::local(warm);
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let live_out = session
            .update_options(
                OptionPatch {
                    model: Some("acp/model-b".into()),
                    reasoning_effort: Some("high".into()),
                    clear_reasoning_effort: false,
                    permission_mode: Some("accept-edits".into()),
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            live_out,
            zpf_codec::WitResult::Ok(OptionUpdateOutcome::AppliedLive)
        );

        let tid = match session
            .start_turn(
                TurnRequest {
                    prompt: "check-opts".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };
        let mut reply = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta(c) => reply.push_str(&c.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }
        assert!(reply.contains("mode=accept-edits"), "应热切至 accept-edits: {reply}");
        assert!(reply.contains("model=acp/model-b"), "应热切至 model-b: {reply}");
        assert!(reply.contains("effort=high"), "应热切至 effort=high: {reply}");

        // 回归校验：先前 model/effort 切换返回仅含 configOptions 的精简响应后，再次热切原生 mode 仍必须保留 modes 块并真实调用 session/set_mode
        let mode_after_model = session
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: None,
                    clear_reasoning_effort: false,
                    permission_mode: Some("plan".into()),
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            mode_after_model,
            zpf_codec::WitResult::Ok(OptionUpdateOutcome::AppliedLive)
        );
        let tid_plan = match session
            .start_turn(
                TurnRequest {
                    prompt: "check-plan-after-model".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };
        let mut reply_plan = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta(c) => reply_plan.push_str(&c.delta),
                AgentEvent::TurnCompleted(done) if done.turn_id == tid_plan => break,
                _ => {}
            }
        }
        assert!(
            reply_plan.contains("mode=plan"),
            "model 切换后再次热切原生 mode 必须仍走 session/set_mode 生效: {reply_plan}"
        );

        let restart_out = session
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: None,
                    clear_reasoning_effort: false,
                    permission_mode: Some("dangerously-skip-permissions".into()),
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            restart_out,
            zpf_codec::WitResult::Ok(OptionUpdateOutcome::RequiresRestart)
        );
        let _ = session.close(InvokeOpts::default()).await.unwrap();

        // 2. 无原生模式列表：仅暴露网关可真实强制的 ask(r1) / accept-edits(r2) / full-access(r4)（AcpCallback）
        let cfg_fallback = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![("FAKE_ACP_NO_NATIVE_MODES".into(), "1".into())],
            runtime_name: "dsh".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };
        let warm_fb = AcpWarmSession::open(cfg_fallback).await.expect("open 必须成功");
        let fb_modes = warm_fb.permission_modes().await;
        let fb_ids: Vec<&str> = fb_modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(fb_ids, vec!["ask", "accept-edits", "full-access"]);
        assert!(fb_modes
            .iter()
            .all(|m| m.enforcement == PermissionEnforcement::AcpCallback));
        let sess_fb = AgentSession::local(warm_fb);
        let _ = sess_fb.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_two_stage_interrupt_and_full_contract_suite() {
    #[cfg(unix)]
    {
        use crate::acp_modes::resolve_acp_permission_modes_with_fallback;
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use crate::contract_test::{run_adapter_contract_suite, ContractFixture};
        use zf_contracts::zeroflow_runtime::adapter::{Adapter, AgentSession};
        use zf_contracts::zeroflow_runtime::types::{AuthState, AuthStatus, 
            HookCapabilities, InteractionMode, OptionPatch, OptionUpdateOutcome,
            PermissionReplyDecision, RuntimeCapability, RuntimeInfo, SessionOpenSpec,
            SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode, TurnRequest,
        };

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3-suite");
        write_acp_v3_fake_server(&fake_acp);

        struct FakeAcpV3Adapter {
            binary: PathBuf,
        }

        #[async_trait::async_trait]
        impl Adapter for FakeAcpV3Adapter {
            async fn probe(&self) -> zpf_sdk::Result<RuntimeInfo> {
                self.probe_with_config(Some(self.binary.display().to_string()), vec![])
                    .await
            }

            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> zpf_sdk::Result<RuntimeInfo> {
                let bin = binary_path.map(PathBuf::from).unwrap_or_else(|| self.binary.clone());
                let env_vec: Vec<(String, String)> =
                    env.into_iter().map(|kv| (kv.key, kv.value)).collect();
                let cat = probe_acp_catalog(&bin, &[], &env_vec, Duration::from_secs(5))
                    .await
                    .unwrap_or_default();
                let (permission_modes, default_permission_mode) =
                    resolve_acp_permission_modes_with_fallback(
                        cat.permission_modes,
                        cat.default_permission_mode,
                        &[],
                    );
                Ok(RuntimeInfo {
                    id: "fake-acp".into(),
                    display_name: "Fake ACP".into(),
                    cli_version: cat.agent_version,
                    binary_path: Some(bin.display().to_string()),
                    online: true,
                    auth: AuthStatus {
                        state: AuthState::Authenticated,
                        account_label: None,
                        auth_method: None,
                        login_hint: None,
                    },
                    status_message: None,
                    capabilities: RuntimeCapability {
                        transport: TransportMode::Acp,
                        supports_resume: true,
                        supports_fork: false,
                        supports_followup: true,
                        steering: if cat.supports_steering {
                            SteeringMode::InjectLive
                        } else {
                            SteeringMode::None
                        },
                        supports_mcp: true,
                        supports_tool_policy: true,
                        supports_reasoning_effort: cat.supports_reasoning_effort,
                        supports_compact: false,
                        supports_compact_instructions: false,
                        supports_context_usage: false,
                        supports_orthogonal_plan: false,
                        supports_native_subagents: true,
                        supports_stop_subagent: false,
                        supports_live_option_update: true,
                        supports_live_permission_callback: true,
                        supports_user_input_callback: false,
                        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
                        instructions_each_start: true,
                        hooks: HookCapabilities {
                            pre_tool_use: true,
                            post_tool_use: true,
                            session_start: true,
                            pre_compact: false,
                        },
                        rewind: zf_contracts::zeroflow_runtime::types::RewindSupport::None,
                        supports_staged_rewind: false,
                        side_question: zf_contracts::zeroflow_runtime::types::SideQuestionMode::None,
                        supports_turn_diff: false,
                        supports_auto_compaction_toggle: false,
                        supports_native_followup_queue: false,
                        supports_queue_mode: false,
                    },
                    permission_modes,
                    default_permission_mode,
                    models: cat.models,
                    slash_commands: cat.slash_commands,
                })
            }

            async fn probe_commands(
                &self,
                _cwd: Option<String>,
                _binary_path: Option<String>,
                _env: Vec<EnvPair>,
            ) -> zpf_sdk::Result<Vec<SlashCommandDescriptor>> {
                Ok(vec![])
            }

            async fn open_session(
                &self,
                spec: SessionOpenSpec,
            ) -> zpf_sdk::Result<zpf_codec::WitResult<AgentSession, String>> {
                let cfg = AcpWarmConfig {
                    binary: self.binary.clone(),
                    args: vec![],
                    cwd: PathBuf::from(&spec.cwd),
                    env: spec.env.into_iter().map(|kv| (kv.key, kv.value)).collect(),
                    runtime_name: "fake-acp".into(),
                    mcp_servers: spec.mcp_servers,
                    tool_policy: spec.tool_policy,
                    resume_session_id: spec.resume_session_id,
                    model: (!spec.model.trim().is_empty() && spec.model != "default")
                        .then_some(spec.model),
                    reasoning_effort: spec.reasoning_effort,
                    permission_mode: spec.permission_mode,
                    interaction_mode: spec.interaction_mode,
                    extra_options: spec.extra_options,
                    system_prompt: Some(spec.system_prompt),
                    prepend_system_prompt_on_first_turn: false,
                    around_session_open: None,
                    launch_only_modes: vec![],
                    launched_with_restart_only_mode: None,
                    effort_requires_restart_if_unsupported_live: false,
                    resource_guard: None,
            dialect: Default::default(),
                };
                match AcpWarmSession::open(cfg).await {
                    Ok(s) => Ok(zpf_codec::WitResult::Ok(AgentSession::local(s))),
                    Err(e) => Ok(zpf_codec::WitResult::Err(e)),
                }
            }
        }

        let adapter = FakeAcpV3Adapter { binary: fake_acp };
        let open_spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "acp/model-a".into(),
            reasoning_effort: None,
            permission_mode: Some("default".into()),
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: None,
            extra_args: vec![],
            system_prompt: String::new(),
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        };
        let mk = |p: &str| TurnRequest {
            prompt: p.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };

        let mut fixture = ContractFixture::new(
            open_spec,
            mk("turn-1"),
            mk("turn-2"),
            OptionPatch {
                model: Some("acp/model-b".into()),
                reasoning_effort: Some("high".into()),
                clear_reasoning_effort: false,
                permission_mode: Some("accept-edits".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec!["default".into(), "accept-edits".into(), "plan".into()];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
        fixture.permission_turn = Some(mk("perm-single"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(mk("subagent-nested"));
        fixture.require_nested_subagent = true;
        fixture.require_provisional_merge = true;
        fixture.interrupt_turn = Some(mk("interrupt-graceful"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("ACP v3 底座必须通过全部 5 项标准 Adapter 契约断言");
    }
}

#[tokio::test]
async fn acp_v3_force_interrupt_and_descendant_background_work_detection() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{InteractionMode, TurnRequest};
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-v3-bg");
        write_acp_v3_fake_server(&fake_acp);

        let mk_cfg = |bin: PathBuf| AcpWarmConfig {
            binary: bin,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-acp".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };
        let mk_turn = |prompt: &str| TurnRequest {
            prompt: prompt.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };

        // 1. 后台子进程活跃探测
        let warm_bg = AcpWarmSession::open(mk_cfg(fake_acp.clone()))
            .await
            .expect("open 必须成功");
        let sess_bg = AgentSession::local(warm_bg);
        let mut rx_bg = sess_bg.events(InvokeOpts::default()).await.unwrap();
        let tid_bg = match sess_bg
            .start_turn(mk_turn("spawn-bg"), InvokeOpts::default())
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx_bg.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid_bg) {
                break;
            }
        }
        let health_bg = sess_bg.health_check(InvokeOpts::default()).await.unwrap();
        assert!(health_bg.alive && !health_bg.busy);
        assert!(
            health_bg.has_active_background_work,
            "子进程树存在活跃后台后代进程时 has_active_background_work 必须为 true"
        );
        let _ = sess_bg.close(InvokeOpts::default()).await.unwrap();
        let health_closed = sess_bg.health_check(InvokeOpts::default()).await.unwrap();
        assert!(!health_closed.alive);

        // 2. 忽略 session/cancel 时的 force=true 强制终止
        let warm_hang = AcpWarmSession::open(mk_cfg(fake_acp))
            .await
            .expect("open 必须成功");
        let sess_hang = AgentSession::local(warm_hang);
        let mut rx_hang = sess_hang.events(InvokeOpts::default()).await.unwrap();
        let tid_hang = match sess_hang
            .start_turn(mk_turn("interrupt-ignore-cancel"), InvokeOpts::default())
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };
        let _ = sess_hang
            .interrupt_turn(tid_hang.clone(), true, InvokeOpts::default())
            .await
            .unwrap();
        let mut saw_interrupted = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx_hang.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TurnCompleted(done) if done.turn_id == tid_hang && done.interrupted => {
                    saw_interrupted = true;
                    break;
                }
                AgentEvent::TurnFailed(done) if done.turn_id == tid_hang && done.interrupted => {
                    saw_interrupted = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_interrupted, "force=true 中断必须产出 interrupted=true 终态事件");
        let h_after = sess_hang.health_check(InvokeOpts::default()).await.unwrap();
        assert!(!h_after.alive, "force=true 中断后进程树必须已被彻底终止");
    }
}

#[tokio::test]
async fn acp_v3_tool_policy_hard_deny_rejects_without_emitting_permission_requested() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{
            InteractionMode, PermissionReply, PermissionReplyDecision, TurnRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-policy");
        let reply_log = tmp.path().join("replies.jsonl");
        std::fs::write(
            &fake_acp,
            format!(
                r#"#!/usr/bin/env python3
import json, sys

log_path = {log:?}

def ask_perm(pid, tool_call):
    print(json.dumps({{
        "jsonrpc": "2.0",
        "id": pid,
        "method": "session/request_permission",
        "params": {{
            "sessionId": "policy-s1",
            "toolCall": tool_call,
            "options": [
                {{"optionId": "allow-always", "kind": "allow_always"}},
                {{"optionId": "allow-once", "kind": "allow_once"}},
                {{"optionId": "reject-always", "kind": "reject_always"}},
                {{"optionId": "reject-once", "kind": "reject_once"}}
            ]
        }}
    }}), flush=True)
    rep = json.loads(sys.stdin.readline())
    with open(log_path, "a") as f:
        f.write(json.dumps({{"id": pid, "result": rep.get("result")}}) + "\n")

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"policy-s1"}}}}), flush=True)
    elif method == "session/prompt":
        # 1. 非 zf shell（allow_shell=false 必须硬拒）
        ask_perm(101, {{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{{"command":"rm -rf /tmp/x"}}}})
        # 2. 文件写入（allow_file_write=false 必须硬拒）
        ask_perm(102, {{"toolCallId":"c2","name":"Write","kind":"edit","rawInput":{{"file_path":"a.txt"}}}})
        # 3. 显式禁用工具（disallowed_tools 必须硬拒）
        ask_perm(103, {{"toolCallId":"c3","name":"SecretTool","title":"SecretTool","kind":"other","rawInput":{{}}}})
        # 4. 合法单条 zf 命令（不得硬拒，也不得静默自动放行，须上报 PermissionRequested）
        ask_perm(104, {{"toolCallId":"c4","name":"Bash","kind":"execute","rawInput":{{"command":"zf artifact list"}}}})
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                log = reply_log.display().to_string()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_acp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-policy".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: false,
                allow_file_write: false,
                allowed_tools: vec![],
                disallowed_tools: vec!["SecretTool".into()],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        let warm = AcpWarmSession::open(cfg).await.expect("open 必须成功");
        let sess = AgentSession::local(warm);
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let tid = match sess
            .start_turn(
                TurnRequest {
                    prompt: "check-policy".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };

        let mut perm_requests = Vec::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::PermissionRequested(req) => {
                    let req_id = req.request_id.clone();
                    perm_requests.push(req);
                    let _ = sess
                        .respond_permission(
                            req_id,
                            PermissionReply {
                                decision: PermissionReplyDecision::AllowOnce,
                                feedback: None,
                                updated_input_json: None,
                            },
                            InvokeOpts::default(),
                        )
                        .await
                        .unwrap();
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }

        assert_eq!(
            perm_requests.len(),
            1,
            "仅合法单条 zf CLI 应上报 PermissionRequested: {perm_requests:?}"
        );
        assert_eq!(
            perm_requests[0].command.as_deref(),
            Some("zf artifact list")
        );

        let raw_log = std::fs::read_to_string(&reply_log).unwrap();
        let replies: Vec<Value> = raw_log
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 4);
        for (idx, expected_id) in [(0, 101), (1, 102), (2, 103)] {
            assert_eq!(replies[idx]["id"], expected_id);
            assert_eq!(
                replies[idx]["result"]["outcome"]["optionId"], "reject-once",
                "硬拒项 {expected_id} 必须立即回传 reject-once（禁选 reject_always）: {}",
                replies[idx]
            );
        }
        assert_eq!(replies[3]["id"], 104);
        assert_eq!(replies[3]["result"]["outcome"]["optionId"], "allow-once");

        let _ = sess.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_interrupt_turn_ignores_stale_turn_id_and_converges_rank4_default() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{InteractionMode, TurnRequest};
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-converge-stale");
        let mode_log = tmp.path().join("set-mode.log");
        let cancel_log = tmp.path().join("cancel.log");
        std::fs::write(
            &fake_acp,
            format!(
                r#"#!/usr/bin/env python3
import json, os, sys

mode_log = {mode_log:?}
cancel_log = {cancel_log:?}
refuse_mode = os.environ.get("FAKE_REFUSE_SET_MODE") == "1"

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"cv-s1","modes":{{"currentModeId":"yolo","availableModes":[{{"id":"default","name":"Default"}},{{"id":"yolo","name":"YOLO"}}]}}}}}}), flush=True)
    elif method == "session/set_mode":
        with open(mode_log, "a") as f:
            f.write(params.get("modeId", "") + "\n")
        if refuse_mode:
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"error":{{"code":-32000,"message":"mode locked"}}}}), flush=True)
        else:
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"currentModeId":params.get("modeId")}}}}), flush=True)
    elif method == "session/cancel":
        with open(cancel_log, "a") as f:
            f.write("cancel\n")
        print(json.dumps({{"jsonrpc":"2.0","id":pending_prompt_id,"result":{{"stopReason":"cancelled"}}}}), flush=True)
    elif method == "session/prompt":
        pending_prompt_id = mid
"#,
                mode_log = mode_log.display().to_string(),
                cancel_log = cancel_log.display().to_string(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_acp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mk_cfg = |env: Vec<(String, String)>| AcpWarmConfig {
            binary: fake_acp.clone(),
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env,
            runtime_name: "test-converge".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        // 1. permission_mode=None 且服务端默认返回 rank=4（yolo）时，必须主动收敛至安全默认模式 default
        let warm = AcpWarmSession::open(mk_cfg(vec![])).await.expect("open 必须成功");
        let sess = AgentSession::local(warm);
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let set_modes = std::fs::read_to_string(&mode_log).unwrap_or_default();
        assert_eq!(
            set_modes.trim(),
            "default",
            "session/new 返回 rank 4 模式时必须主动切回安全默认模式 default: {set_modes:?}"
        );

        // 2. 陈旧 turn_id 的 interrupt_turn(force=false/true) 均不得取消或强杀活跃轮次
        let tid = match sess
            .start_turn(
                TurnRequest {
                    prompt: "hold".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };
        let _ = sess
            .interrupt_turn("stale-turn-999".into(), false, InvokeOpts::default())
            .await
            .unwrap();
        let _ = sess
            .interrupt_turn("stale-turn-999".into(), true, InvokeOpts::default())
            .await
            .unwrap();
        let h_mid = sess.health_check(InvokeOpts::default()).await.unwrap();
        assert!(
            h_mid.alive && h_mid.busy,
            "陈旧 turn_id 的中断不得影响当前活跃轮次"
        );
        assert!(
            !cancel_log.exists(),
            "陈旧 turn_id 不得向服务端发送 session/cancel"
        );

        // 使用正确的 turn_id 可正常优雅中断
        let _ = sess
            .interrupt_turn(tid.clone(), false, InvokeOpts::default())
            .await
            .unwrap();
        let mut saw_int = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid && done.interrupted) {
                saw_int = true;
                break;
            }
        }
        assert!(saw_int, "匹配 turn_id 的优雅中断必须正常结束当前轮次");
        let _ = sess.close(InvokeOpts::default()).await.unwrap();

        // 3. 服务端拒绝收敛切换时必须发射 CapabilityDegraded 事件
        let warm_refuse = AcpWarmSession::open(mk_cfg(vec![(
            "FAKE_REFUSE_SET_MODE".into(),
            "1".into(),
        )]))
        .await
        .expect("服务端拒绝收敛时不应阻塞 open");
        let sess_refuse = AgentSession::local(warm_refuse);
        let mut rx_refuse = sess_refuse.events(InvokeOpts::default()).await.unwrap();
        let mut saw_degraded = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(3), rx_refuse.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::CapabilityDegraded(ref msg) if msg.contains("acp_initial_mode_failed:default")) {
                saw_degraded = true;
                break;
            }
        }
        assert!(saw_degraded, "服务端拒绝 rank 4 安全收敛时必须发射 CapabilityDegraded");
        let _ = sess_refuse.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_start_turn_rejects_restart_only_mode_override_and_skips_pre_interrupted_prompt() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{
            InteractionMode, PermissionEnforcement, PermissionModeDescriptor, TurnRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-mode-guard");
        let in_set_mode = tmp.path().join("in-set-mode");
        let release_set_mode = tmp.path().join("release-set-mode");
        let prompt_log = tmp.path().join("prompts.log");
        std::fs::write(
            &fake_acp,
            format!(
                r#"#!/usr/bin/env python3
import json, os, sys, time

in_flag = {in_flag:?}
rel_flag = {rel_flag:?}
prompt_log = {prompt_log:?}

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"mg-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"plan","name":"Plan"}}]}}}}}}), flush=True)
    elif method == "session/set_mode":
        if params.get("modeId") == "plan":
            with open(in_flag, "w") as f:
                f.write("1")
            deadline = time.time() + 5.0
            while not os.path.exists(rel_flag) and time.time() < deadline:
                time.sleep(0.01)
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
    elif method == "session/prompt":
        with open(prompt_log, "a") as f:
            f.write(params["prompt"][0]["text"] + "\n")
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                in_flag = in_set_mode.display().to_string(),
                rel_flag = release_set_mode.display().to_string(),
                prompt_log = prompt_log.display().to_string(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_acp, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg = AcpWarmConfig {
            binary: fake_acp,
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: vec![],
            runtime_name: "test-mode-guard".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: None,
            permission_mode: Some("default".into()),
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![PermissionModeDescriptor {
                id: "yolo".into(),
                label: "YOLO".into(),
                description: None,
                rank: 4,
                is_plan: false,
                enforcement: PermissionEnforcement::Hybrid,
                requires_restart: true,
            }],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: None,
            dialect: Default::default(),
        };

        let warm = AcpWarmSession::open(cfg).await.expect("open 必须成功");
        let sess = std::sync::Arc::new(AgentSession::local(warm));
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();

        // 1. start_turn 传启动参数独占模式覆写必须拒绝并回滚 busy
        let res = sess
            .start_turn(
                TurnRequest {
                    prompt: "should-not-run".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: Some("yolo".into()),
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        match res {
            zpf_codec::WitResult::Err(msg) => {
                assert!(msg.contains("重启"), "错误信息必须明确提示需重启会话: {msg}");
            }
            zpf_codec::WitResult::Ok(tid) => panic!("不应启动需重启模式的轮次: {tid}"),
        }
        let h_after_reject = sess.health_check(InvokeOpts::default()).await.unwrap();
        assert!(!h_after_reject.busy, "拒绝后必须回滚 busy=false");

        // 2. 等待 apply_session_mode 期间触发中断时，不得发送 session/prompt，须直接产出 interrupted=true
        let sess_for_turn = std::sync::Arc::clone(&sess);
        let turn_task = tokio::spawn(async move {
            sess_for_turn
                .start_turn(
                    TurnRequest {
                        prompt: "pre-interrupted".into(),
                        attachments: vec![],
                        model_override: None,
                        reasoning_effort_override: None,
                        permission_mode_override: None,
                        interaction_mode_override: Some(InteractionMode::Plan),
                        extra_options_override: Vec::new(),
                        system_note: None,
                    },
                    InvokeOpts::default(),
                )
                .await
                .unwrap()
        });

        tokio::time::timeout(Duration::from_secs(5), async {
            while !in_set_mode.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("假服务端必须进入 session/set_mode");

        let _ = sess
            .interrupt_turn(String::new(), false, InvokeOpts::default())
            .await
            .unwrap();
        std::fs::write(&release_set_mode, "go").unwrap();

        let interrupted_tid = match turn_task.await.unwrap() {
            zpf_codec::WitResult::Ok(id) => id,
            zpf_codec::WitResult::Err(e) => panic!("{e}"),
        };

        let mut saw_pre_int = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(
                ev,
                AgentEvent::TurnCompleted(done)
                    if done.turn_id == interrupted_tid && done.interrupted
            ) {
                saw_pre_int = true;
                break;
            }
        }
        assert!(saw_pre_int, "预中断轮次必须产出 TurnCompleted(interrupted=true)");
        assert!(!sess.health_check(InvokeOpts::default()).await.unwrap().busy);
        assert!(
            !prompt_log.exists(),
            "预中断与被拒轮次均不得向服务端发送 session/prompt"
        );

        let _ = sess.close(InvokeOpts::default()).await.unwrap();
    }
}

#[tokio::test]
async fn acp_v3_probe_catalog_with_cwd_collects_commands_extra_options_and_context_window() {
    #[cfg(unix)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let log_path = tmp.path().join("probe-log.jsonl");
        let fake_acp = tmp.path().join("fake-acp-probe");

        write_executable(
            &fake_acp,
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

log_path = {log_path:?}

def record(obj):
    with open(log_path, "a") as f:
        f.write(json.dumps(obj) + "\n")

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        record({{
            "event": "init",
            "disable_hooks": os.environ.get("ZEROFLOW_DISABLE_USER_HOOKS"),
            "claude_disable_hooks": os.environ.get("CLAUDE_CODE_DISABLE_HOOKS"),
        }})
        send({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"version": "3.1.0"}},
                "agentCapabilities": {{"sessionCapabilities": {{"delete": {{}}}}}},
                "_meta": {{
                    "modelState": {{
                        "currentModelId": "m-alpha",
                        "availableModels": [
                            {{
                                "modelId": "m-alpha",
                                "name": "Alpha",
                                "max_context_tokens": 256000
                            }},
                            {{
                                "modelId": "m-beta",
                                "name": "Beta",
                                "_meta": {{"contextWindow": 512000}}
                            }}
                        ]
                    }}
                }},
                "modes": {{
                    "currentModeId": "default",
                    "availableModes": [{{"id": "default", "name": "Default"}}]
                }}
            }}
        }})
    elif method == "session/new":
        record({{"event": "session/new", "params": params}})
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": "p-1",
                "update": {{
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        {{
                            "name": "review",
                            "description": "Review code",
                            "aliases": ["rv"],
                            "input": {{"hint": "{{{{target}}}}"}}
                        }},
                        {{
                            "name": "mcp:github:pr",
                            "description": "Inspect PR",
                            "source": "mcp"
                        }}
                    ]
                }}
            }}
        }})
        send({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "sessionId": "p-1",
                "configOptions": [
                    {{"id": "model", "category": "model", "currentValue": "m-alpha", "options": [{{"value": "m-alpha", "name": "Alpha"}}]}},
                    {{"id": "mode", "category": "mode", "currentValue": "default", "options": [{{"value": "default", "name": "Default"}}]}},
                    {{"id": "effort", "category": "thought_level", "currentValue": "medium", "options": [{{"value": "medium", "name": "Medium"}}]}},
                    {{
                        "id": "service_tier",
                        "category": "speed",
                        "name": "Speed",
                        "currentValue": "standard",
                        "options": [
                            {{"value": "standard", "name": "Standard"}},
                            {{"value": "fast", "name": "Fast"}}
                        ]
                    }},
                    {{
                        "id": "fast_mode",
                        "type": "boolean",
                        "name": "Fast Mode",
                        "currentValue": "false"
                    }}
                ]
            }}
        }})
    elif method == "session/delete":
        record({{"event": "session/delete", "params": params}})
        send({{"jsonrpc": "2.0", "id": mid, "result": {{}}}})
"#,
                log_path = log_path.display().to_string()
            ),
        );

        // 故意传入试图关闭钩子保护的环境变量，断言被动探测仍强制锁定为 "1"。
        let override_env = vec![
            ("ZEROFLOW_DISABLE_USER_HOOKS".to_string(), "0".to_string()),
            ("CLAUDE_CODE_DISABLE_HOOKS".to_string(), "0".to_string()),
        ];
        let cat = probe_acp_catalog_with_cwd(
            &fake_acp,
            &[],
            &override_env,
            Duration::from_secs(5),
            Some(&ws),
            true,
        )
        .await
        .expect("probe_acp_catalog_with_cwd 应成功");
        assert!(cat.commands_probed_ok);

        assert_eq!(cat.models.len(), 2);
        assert_eq!(cat.models[0].context_window, 256_000);
        assert_eq!(cat.models[1].context_window, 512_000);
        assert!(cat.supports_reasoning_effort);
        let opt_ids: Vec<&str> = cat.models[0]
            .options
            .iter()
            .map(|o| o.id.as_str())
            .collect();
        assert_eq!(opt_ids, vec!["service_tier", "fast_mode"]);
        assert_eq!(
            cat.models[0].options[0].role,
            zf_contracts::zeroflow_runtime::types::OptionRole::Speed
        );

        let review = cat
            .slash_commands
            .iter()
            .find(|c| c.name == "review")
            .expect("应采集到 review 命令");
        assert_eq!(review.kind, "command");
        assert_eq!(review.aliases, vec!["rv"]);
        assert!(review.insert_only);

        let mcp_cmd = cat
            .slash_commands
            .iter()
            .find(|c| c.name == "mcp:github:pr")
            .expect("应采集到 mcp:github:pr");
        assert_eq!(mcp_cmd.kind, "mcp_prompt");

        let logs: Vec<Value> = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let new_log = logs
            .iter()
            .find(|e| e["event"] == "session/new")
            .expect("即使 initialize 已有模型和权限，collect_commands=true 仍应进入 session/new");
        assert_eq!(new_log["params"]["cwd"], ws.display().to_string());
        assert_eq!(new_log["params"]["mcpServers"], json!([]));
        assert!(logs.iter().any(|e| e["event"] == "session/delete"));
        assert!(logs.iter().any(|e| e["event"] == "init"
            && e["disable_hooks"] == "1"
            && e["claude_disable_hooks"] == "1"));

        // 二次 probe_acp_commands 应命中磁盘指纹缓存，不重复冷启 session/new。
        let cmds_1 = probe_acp_commands(
            &fake_acp,
            &[],
            Some(&ws),
            &[],
            Duration::from_secs(5),
        )
        .await;
        let new_count_after_first = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .filter(|l| l.contains("\"session/new\""))
            .count();
        let cmds_2 = probe_acp_commands(
            &fake_acp,
            &[],
            Some(&ws),
            &[],
            Duration::from_secs(5),
        )
        .await;
        let new_count_after_second = std::fs::read_to_string(&log_path)
            .unwrap()
            .lines()
            .filter(|l| l.contains("\"session/new\""))
            .count();
        assert_eq!(cmds_1.len(), 2);
        assert_eq!(cmds_2.len(), 2);
        assert_eq!(new_count_after_first, new_count_after_second);

        // extract_context_window 兼容全部 6 种字段路径。
        assert_eq!(extract_context_window(&json!({"contextWindow": 100})), 100);
        assert_eq!(extract_context_window(&json!({"context_window": 200})), 200);
        assert_eq!(extract_context_window(&json!({"maxContextTokens": 300})), 300);
        assert_eq!(extract_context_window(&json!({"max_context_tokens": 400})), 400);
        assert_eq!(
            extract_context_window(&json!({"_meta": {"totalContextTokens": 500}})),
            500
        );
        assert_eq!(
            extract_context_window(&json!({"_meta": {"contextWindow": 600}})),
            600
        );
        // 显式 null 不得短路回退到 _meta.contextWindow。
        assert_eq!(
            extract_context_window(&json!({"contextWindow": null, "_meta": {"contextWindow": 200000}})),
            200_000
        );
    }
}

#[tokio::test]
async fn acp_v3_probe_commands_does_not_negative_cache_failed_session_new() {
    #[cfg(unix)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let ready_flag = tmp.path().join("session-new-ready");
        let fake_acp = tmp.path().join("fake-acp-flaky-new");

        write_executable(
            &fake_acp,
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

ready_flag = {ready_flag:?}

def send(obj):
    print(json.dumps(obj), flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": mid,
            "result": {{
                "protocolVersion": 1,
                "agentInfo": {{"version": "1.0.0"}}
            }}
        }})
    elif method == "session/new":
        if not os.path.exists(ready_flag):
            send({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32000, "message": "temporary failure"}}}})
            continue
        send({{
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {{
                "sessionId": "ok-1",
                "update": {{
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{{"name": "recovered", "description": "After retry"}}]
                }}
            }}
        }})
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "ok-1"}}}})
    elif method == "session/close":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{}}}})
"#,
                ready_flag = ready_flag.display().to_string()
            ),
        );

        let first = probe_acp_commands(&fake_acp, &[], Some(&ws), &[], Duration::from_secs(5)).await;
        assert!(first.is_empty(), "session/new 失败时应返回空列表");

        std::fs::write(&ready_flag, "1").unwrap();
        let second = probe_acp_commands(&fake_acp, &[], Some(&ws), &[], Duration::from_secs(5)).await;
        assert_eq!(second.len(), 1, "失败结果绝不能负缓存阻断后续成功探测");
        assert_eq!(second[0].name, "recovered");
    }
}

#[tokio::test]
async fn acp_v3_clear_reasoning_effort_and_extra_options_override_ordering() {
    #[cfg(unix)]
    {
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};
        use zf_contracts::zeroflow_runtime::adapter::AgentSession;
        use zf_contracts::zeroflow_runtime::types::{
            InteractionMode, OptionPatch, OptionUpdateOutcome, OptionValue, TurnRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_acp = tmp.path().join("fake-acp-effort-reset");
        let rpc_log = tmp.path().join("rpc-order.jsonl");

        write_executable(
            &fake_acp,
            &format!(
                r#"#!/usr/bin/env python3
import json, os, sys

log_path = {log_path:?}
allow_default = os.environ.get("ALLOW_EFFORT_DEFAULT") == "1"
effort = "medium"
speed = "standard"

def record(method, params):
    with open(log_path, "a") as f:
        f.write(json.dumps({{"method": method, "params": params}}) + "\n")

def send(obj):
    print(json.dumps(obj), flush=True)

def cfg_opts():
    opts = [{{"value": "low", "name": "Low"}}, {{"value": "medium", "name": "Medium"}}, {{"value": "high", "name": "High"}}]
    if allow_default:
        opts.insert(0, {{"value": "default", "name": "Default"}})
    return [
        {{"id": "effort", "category": "thought_level", "currentValue": effort, "options": opts}},
        {{"id": "service_tier", "category": "speed", "currentValue": speed, "options": [{{"value": "standard", "name": "Standard"}}, {{"value": "fast", "name": "Fast"}}]}},
    ]

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"protocolVersion": 1}}}})
    elif method == "session/new":
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"sessionId": "er-1", "configOptions": cfg_opts()}}}})
    elif method == "session/set_config_option":
        record(method, params)
        cid = params.get("configId")
        val = params.get("value")
        if cid == "effort":
            if val is None and not allow_default:
                send({{"jsonrpc": "2.0", "id": mid, "error": {{"code": -32602, "message": "null unsupported"}}}})
                continue
            effort = val or "default"
        elif cid == "service_tier":
            speed = val
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"configOptions": cfg_opts()}}}})
    elif method == "session/prompt":
        record(method, params)
        send({{"jsonrpc": "2.0", "id": mid, "result": {{"stopReason": "end_turn"}}}})
"#,
                log_path = rpc_log.display().to_string()
            ),
        );

        let make_cfg = |allow_default: bool| AcpWarmConfig {
            binary: fake_acp.clone(),
            args: vec![],
            cwd: tmp.path().to_path_buf(),
            env: if allow_default {
                vec![("ALLOW_EFFORT_DEFAULT".into(), "1".into())]
            } else {
                vec![]
            },
            runtime_name: "test-effort-reset".into(),
            mcp_servers: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
            model: None,
            reasoning_effort: Some("high".into()),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: vec![],
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: true,
            resource_guard: None,
            dialect: Default::default(),
        };

        // 1. 支持默认档时 clear_reasoning_effort=true 实时重置并返回 AppliedLive。
        let sess_live = AgentSession::local(AcpWarmSession::open(make_cfg(true)).await.unwrap());
        let outcome = match sess_live
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: None,
                    clear_reasoning_effort: true,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![OptionValue {
                        id: " __zf_speed".into(),
                        value: "true".into(),
                    }],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(v) => v,
            zpf_codec::WitResult::Err(e) => panic!("update_options 失败: {e}"),
        };
        assert_eq!(outcome, OptionUpdateOutcome::AppliedLive);

        // 2. start_turn 透传 extra_options_override 时须剥离 __zf_* 并在 session/prompt 前原子下发。
        let mut rx = sess_live.events(InvokeOpts::default()).await.unwrap();
        let tid = match sess_live
            .start_turn(
                TurnRequest {
                    prompt: "go".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: vec![
                        OptionValue {
                            id: "__zf_context_tier".into(),
                            value: "1m".into(),
                        },
                        OptionValue {
                            id: "service_tier".into(),
                            value: "fast".into(),
                        },
                    ],
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(v) => v,
            zpf_codec::WitResult::Err(e) => panic!("start_turn 失败: {e}"),
        };
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
                break;
            }
        }
        let _ = sess_live.close(InvokeOpts::default()).await.unwrap();

        let logs: Vec<Value> = std::fs::read_to_string(&rpc_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(
            !logs.iter().any(|e| {
                e["method"] == "session/set_config_option"
                    && e["params"]["configId"]
                        .as_str()
                        .is_some_and(|id| id.trim().starts_with("__zf_"))
            }),
            "合成选项 __zf_*（含前导空白）严禁下发给 ACP 服务端"
        );
        assert!(logs.iter().any(|e| {
            e["method"] == "session/set_config_option"
                && e["params"]["configId"] == "effort"
                && e["params"]["value"] == "default"
        }));
        let speed_pos = logs
            .iter()
            .position(|e| {
                e["method"] == "session/set_config_option"
                    && e["params"]["configId"] == "service_tier"
                    && e["params"]["value"] == "fast"
            })
            .expect("必须在 session/prompt 前设置 service_tier=fast");
        let prompt_pos = logs
            .iter()
            .position(|e| e["method"] == "session/prompt")
            .expect("必须发送 session/prompt");
        assert!(speed_pos < prompt_pos);

        // 3. 不支持重置时 clear_reasoning_effort=true 诚实返回 RequiresRestart。
        let sess_restart =
            AgentSession::local(AcpWarmSession::open(make_cfg(false)).await.unwrap());
        let outcome_restart = match sess_restart
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: None,
                    clear_reasoning_effort: true,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            zpf_codec::WitResult::Ok(v) => v,
            zpf_codec::WitResult::Err(e) => panic!("update_options 失败: {e}"),
        };
        assert_eq!(outcome_restart, OptionUpdateOutcome::RequiresRestart);
        let _ = sess_restart.close(InvokeOpts::default()).await.unwrap();
    }
}

//! Claude Code v3 适配器契约测试与专项单元测试（零外网、零真实 `$ZF_HOME`、事件驱动零 `sleep`）。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use zf_contracts::zeroflow_runtime::adapter::{Adapter, AgentSession, AgentSessionResource};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, AuthState, EnvPair, HookEventKind, HookSpec, InteractionMode,
    McpServerSpec, McpTransport, OptionKind, OptionPatch, OptionRole, OptionUpdateOutcome,
    OptionValue, PermissionReply, PermissionReplyDecision, RewindSupport, RuntimeInfo,
    SessionOpenSpec, SideQuestionMode, SkillDeliveryMode, SkillRootSpec, SlashCommandDescriptor,
    SubagentStatus, ToolPolicySpec, TransportMode, TurnRequest,
};
use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};
use zpf_codec::WitResult;
use zpf_sdk::{InvokeOpts, Result};

use crate::permissions::{
    build_claude_permission_control_response, check_tool_policy_hard_deny, is_disable_setting,
    resolve_claude_permission_modes, validate_updated_input_json, CLAUDE_MODE_ACCEPT_EDITS,
    CLAUDE_MODE_AUTO, CLAUDE_MODE_BYPASS, CLAUDE_MODE_DEFAULT, CLAUDE_MODE_PLAN,
};
use crate::session_v3::ClaudeWarmSession;
use crate::subagent::{ClaudeSubagentTracker, MAX_SUBAGENT_NESTING_DEPTH};
use crate::{
    build_claude_stream_json_user_line, claude_capabilities, encode_base64,
    extract_tool_result_text, extract_xml_tag_contents, parse_claude_initialize_commands,
    parse_claude_message_events, prepare_claude_launch, prepare_claude_launch_with_uid,
    probe_claude_runtime, render_claude_settings_json, strip_ansi_codes, ClaudeRuntimeImpl,
    FallbackStageGuard,
};

fn base_open_spec(stage_dir: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: stage_dir.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "claude-sonnet-4-5".into(),
        reasoning_effort: Some("high".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: None,
        extra_args: vec![],
        system_prompt: "你是架构师".into(),
        env: vec![],
        mcp_servers: vec![McpServerSpec {
            id: "zeroflow-ui".into(),
            transport: McpTransport::Stdio,
            command: Some("/bin/zf".into()),
            args: vec!["ui-mcp".into()],
            url: None,
            headers: vec![],
            env: vec![],
            priority: true,
        }],
        hooks: vec![HookSpec {
            event: HookEventKind::SessionStart,
            matcher: Some("compact|resume|clear".into()),
            command: "/bin/zf".into(),
            args: vec!["hook".into(), "session-start".into()],
            timeout_secs: 5,
        }],
        skill_roots: vec![SkillRootSpec {
            id: "node-skills".into(),
            root_dir: "/tmp/flat".into(),
            plugin_dir: "/tmp/plugin".into(),
        }],
        tool_policy: ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec!["Read".into(), "Bash(zf *)".into()],
            disallowed_tools: vec!["AskUserQuestion".into()],
            zf_bin_path: "/bin/zf".into(),
        },
        resume_session_id: None,
    }
}

fn plain_turn(prompt: &str) -> TurnRequest {
    TurnRequest {
        prompt: prompt.into(),
        attachments: vec![],
        model_override: None,
        reasoning_effort_override: None,
        permission_mode_override: None,
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    }
}

#[test]
fn claude_launch_omits_permission_prompts_none_and_passes_native_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let mut spec = base_open_spec(tmp.path());

    // 默认不传 permission_mode 时收敛为安全 default，绝不含 --permission-prompts none
    let launch_def = prepare_claude_launch_with_uid(&spec, false).unwrap();
    assert!(
        !launch_def.args.iter().any(|a| a == "--permission-prompts"),
        "绝不可再传递 --permission-prompts none: {:?}",
        launch_def.args
    );
    let pmode_pos = launch_def
        .args
        .iter()
        .position(|a| a == "--permission-mode")
        .unwrap();
    assert_eq!(launch_def.args[pmode_pos + 1], CLAUDE_MODE_DEFAULT);
    assert!(launch_def.args.contains(&"--permission-prompt-tool".to_string()));
    assert!(launch_def.args.contains(&"--input-format".to_string()));

    // 透传全部 5 种原生模式
    for mode in [
        CLAUDE_MODE_DEFAULT,
        CLAUDE_MODE_ACCEPT_EDITS,
        CLAUDE_MODE_PLAN,
        CLAUDE_MODE_AUTO,
        CLAUDE_MODE_BYPASS,
    ] {
        spec.permission_mode = Some(mode.into());
        let l = prepare_claude_launch_with_uid(&spec, false).unwrap();
        let pos = l.args.iter().position(|a| a == "--permission-mode").unwrap();
        assert_eq!(l.args[pos + 1], mode);
    }

    // uid=0 且无 IS_SANDBOX=1 时必须过滤 bypassPermissions，fail-closed 回退至 default
    spec.permission_mode = Some(CLAUDE_MODE_BYPASS.into());
    let launch_root = prepare_claude_launch_with_uid(&spec, true).unwrap();
    let pos_root = launch_root
        .args
        .iter()
        .position(|a| a == "--permission-mode")
        .unwrap();
    assert_eq!(launch_root.args[pos_root + 1], CLAUDE_MODE_DEFAULT);
    assert!(!launch_root
        .args
        .iter()
        .any(|a| a.contains("skip-permissions")));

    // uid=0 且显式 IS_SANDBOX=1 时允许透传 bypassPermissions
    spec.env.push(EnvPair {
        key: "IS_SANDBOX".into(),
        value: "1".into(),
    });
    let launch_sandbox = prepare_claude_launch_with_uid(&spec, true).unwrap();
    let pos_sb = launch_sandbox
        .args
        .iter()
        .position(|a| a == "--permission-mode")
        .unwrap();
    assert_eq!(launch_sandbox.args[pos_sb + 1], CLAUDE_MODE_BYPASS);
}

#[test]
fn claude_permission_modes_filter_root_without_sandbox_and_org_policies() {
    // 非 root 默认返回全部 5 档原生模式
    let (all_modes, def) = resolve_claude_permission_modes(None, None, &[], false);
    let ids: Vec<&str> = all_modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions"
        ]
    );
    assert_eq!(def.as_deref(), Some("default"));
    assert!(all_modes.iter().find(|m| m.id == "plan").unwrap().is_plan);
    assert_eq!(all_modes.iter().find(|m| m.id == "auto").unwrap().rank, 3);
    assert_eq!(
        all_modes
            .iter()
            .find(|m| m.id == "bypassPermissions")
            .unwrap()
            .rank,
        4
    );

    // uid=0 且无 IS_SANDBOX=1：过滤 bypassPermissions
    let (root_modes, _) = resolve_claude_permission_modes(None, None, &[], true);
    assert!(!root_modes.iter().any(|m| m.id == "bypassPermissions"));

    // uid=0 + IS_SANDBOX=1：保留 bypassPermissions
    let sb_env = vec![EnvPair {
        key: "IS_SANDBOX".into(),
        value: "1".into(),
    }];
    let (sb_modes, _) = resolve_claude_permission_modes(None, None, &sb_env, true);
    assert!(sb_modes.iter().any(|m| m.id == "bypassPermissions"));

    // 组织设置禁用 bypass 与 auto
    let org_settings = json!({
        "permissions": {
            "disableBypassPermissionsMode": "disable",
            "disableAutoMode": "disable"
        }
    });
    let (org_modes, _) = resolve_claude_permission_modes(None, Some(&org_settings), &[], false);
    let org_ids: Vec<&str> = org_modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(org_ids, vec!["default", "acceptEdits", "plan"]);
}

#[test]
fn claude_zero_pollution_control_response_rewrites_destination_to_session_and_forwards_deny_feedback()
{
    let orig_input = json!({ "command": "cargo test" });
    let suggestions = vec![json!({
        "type": "addRules",
        "rules": [{ "toolName": "Bash", "ruleContent": "cargo test" }],
        "behavior": "allow",
        "destination": "userSettings"
    })];

    let allow_session = build_claude_permission_control_response(
        "req-1",
        "Bash",
        &orig_input,
        &suggestions,
        &PermissionReply {
            decision: PermissionReplyDecision::AllowSession,
            feedback: None,
            updated_input_json: None,
        },
    );
    assert_eq!(allow_session["response"]["response"]["behavior"], "allow");
    assert_eq!(
        allow_session["response"]["response"]["updatedPermissions"][0]["destination"],
        "session",
        "AllowSession 必须把所有 updatedPermissions.destination 强改写为 session，绝不写脏用户/项目设置"
    );

    let allow_once = build_claude_permission_control_response(
        "req-2",
        "Bash",
        &orig_input,
        &suggestions,
        &PermissionReply {
            decision: PermissionReplyDecision::AllowOnce,
            feedback: None,
            updated_input_json: None,
        },
    );
    assert!(allow_once["response"]["response"]
        .get("updatedPermissions")
        .is_none());

    let deny = build_claude_permission_control_response(
        "req-3",
        "Bash",
        &orig_input,
        &suggestions,
        &PermissionReply {
            decision: PermissionReplyDecision::Deny,
            feedback: Some("请改用 --no-run 仅做编译检查".into()),
            updated_input_json: None,
        },
    );
    assert_eq!(deny["response"]["response"]["behavior"], "deny");
    assert_eq!(deny["response"]["response"]["interrupt"], false);
    assert_eq!(
        deny["response"]["response"]["message"].as_str(),
        Some("用户拒绝执行 `Bash`：请改用 --no-run 仅做编译检查")
    );

    // 非法或非对象 updated_input_json 必须 fail-closed 拒绝，绝不回退放行原始输入
    let bad_allow = build_claude_permission_control_response(
        "req-4",
        "Bash",
        &orig_input,
        &suggestions,
        &PermissionReply {
            decision: PermissionReplyDecision::AllowOnce,
            feedback: None,
            updated_input_json: Some("{bad json".into()),
        },
    );
    assert_eq!(bad_allow["response"]["response"]["behavior"], "deny");
    let non_obj_allow = build_claude_permission_control_response(
        "req-5",
        "Bash",
        &orig_input,
        &suggestions,
        &PermissionReply {
            decision: PermissionReplyDecision::AllowSession,
            feedback: None,
            updated_input_json: Some("[1,2,3]".into()),
        },
    );
    assert_eq!(non_obj_allow["response"]["response"]["behavior"], "deny");
    assert!(validate_updated_input_json(Some(r#"{"command":"ls"}"#)).is_ok());
    assert!(validate_updated_input_json(Some("   ")).unwrap().is_none());
}

#[test]
fn claude_is_disable_setting_handles_truthy_and_falsy_strings() {
    for raw in [json!(true), json!("disable"), json!("disabled"), json!("true"), json!("on"), json!("1"), json!(" TRUE ")] {
        assert!(is_disable_setting(Some(&raw)), "应判定为禁用: {raw}");
    }
    for raw in [json!(false), json!("false"), json!("off"), json!("0"), json!(" FALSE "), json!(""), json!(0), json!(1)] {
        assert!(!is_disable_setting(Some(&raw)), "不应判定为禁用: {raw}");
    }
    assert!(!is_disable_setting(None));

    // disableBypassPermissionsMode="false" 与 disableAutoMode="0" 不可误过滤对应模式
    let (modes, _default_mode) = resolve_claude_permission_modes(
        Some(&json!({
            "availablePermissionModes": ["default", "acceptEdits", "plan", "auto", "bypassPermissions"],
            "disableBypassPermissionsMode": "false",
            "disableAutoMode": "0"
        })),
        Some(&json!({
            "disableBypassPermissionsMode": "off",
            "disableAutoMode": "false"
        })),
        &[],
        false,
    );
    let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        ids,
        vec!["default", "acceptEdits", "plan", "auto", "bypassPermissions"]
    );
}

#[test]
fn claude_task_progress_resolves_provisional_tool_use_id() {
    let mut tracker = ClaudeSubagentTracker::new();
    let (prov_sid, _) = tracker.resolve_parent_tool_use_id(Some("toolu_prog_1"), "t1");
    assert_eq!(prov_sid.as_deref(), Some("prov-toolu_prog_1"));

    let progress_evs = tracker.handle_task_progress(
        &json!({
            "type": "system",
            "subtype": "task_progress",
            "tool_use_id": "toolu_prog_1",
            "last_tool_name": "Read"
        }),
        "t1",
    );
    assert!(progress_evs.iter().any(|ev| matches!(
        ev,
        AgentEvent::SubagentUpdated(u)
            if u.subagent_id == "prov-toolu_prog_1"
                && u.status == SubagentStatus::Running
                && u.current_action.as_deref() == Some("Read")
    )));
}

#[tokio::test]
async fn claude_steer_turn_preregisters_before_write_and_rolls_back_on_error() {
    let session = Arc::new(ClaudeWarmSession::new_for_unit_test("t-steer", "orig-uuid", None));
    let stdin_arc = session.stdin_lock();
    let stdin_guard = stdin_arc.lock().await;

    let s_clone = Arc::clone(&session);
    let task = tokio::spawn(async move {
        s_clone
            .steer_turn("t-steer".into(), "followup".into(), vec![])
            .await
            .unwrap()
    });

    let mut observed = false;
    for _ in 0..200 {
        if let Some((pending, prompts)) = session.active_turn_accounting() {
            if pending == 2 && prompts.len() == 2 && prompts.contains("orig-uuid") {
                observed = true;
                break;
            }
        }
        tokio::task::yield_now().await;
    }
    assert!(observed, "steer_turn 必须在写入 stdin 前预注册 pending_results 与 followup_uuid");

    drop(stdin_guard);
    let res = task.await.unwrap();
    assert!(matches!(res, WitResult::Err(_)));

    let (pending_after, prompts_after) = session.active_turn_accounting().unwrap();
    assert_eq!(pending_after, 1, "写入失败后必须回滚 pending_results");
    assert_eq!(prompts_after.len(), 1, "写入失败后必须精确移除 followup_uuid");
    assert!(prompts_after.contains("orig-uuid"));
}

#[tokio::test]
async fn claude_compact_returns_err_when_interrupted() {
    // 场景 A：TurnOutcome 携带 interrupted=true
    let (tx1, rx1) = oneshot::channel();
    let s1 = ClaudeWarmSession::new_for_unit_test("t-cmp-1", "u1", Some(tx1));
    s1.finish_active_turn_interrupted_for_test(None).await;
    let res1 = rx1.await.unwrap();
    assert!(matches!(res1, Err(msg) if msg.contains("会话压缩已中断")));

    // 场景 B：轮次自身已被标记 turn.interrupted=true，收到 Completed(interrupted=false)
    let (tx2, rx2) = oneshot::channel();
    let s2 = ClaudeWarmSession::new_for_unit_test("t-cmp-2", "u2", Some(tx2));
    s2.mark_active_turn_interrupted_for_test();
    s2.finish_active_turn_completed_for_test(Some("ok".into())).await;
    let res2 = rx2.await.unwrap();
    assert!(matches!(res2, Err(msg) if msg.contains("会话压缩已中断")));
}

#[tokio::test]
async fn claude_respond_permission_rejects_invalid_updated_input_and_keeps_pending() {
    let session = ClaudeWarmSession::new_for_unit_test("t-perm", "u-perm", None);
    let mut rx = session
        .insert_pending_permission_for_test("perm-1", "t-perm")
        .await;

    let bad = session
        .respond_permission(
            "perm-1".into(),
            PermissionReply {
                decision: PermissionReplyDecision::AllowOnce,
                feedback: None,
                updated_input_json: Some("{broken".into()),
            },
        )
        .await
        .unwrap();
    assert!(matches!(bad, WitResult::Err(msg) if msg.contains("updated_input_json 不是合法 JSON")));
    assert_eq!(session.has_pending_permission_for_test("perm-1").await, (true, 1));
    assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));

    let non_obj = session
        .respond_permission(
            "perm-1".into(),
            PermissionReply {
                decision: PermissionReplyDecision::AllowSession,
                feedback: None,
                updated_input_json: Some("42".into()),
            },
        )
        .await
        .unwrap();
    assert!(matches!(non_obj, WitResult::Err(msg) if msg.contains("updated_input_json 不是合法 JSON")));
    assert_eq!(session.has_pending_permission_for_test("perm-1").await, (true, 1));

    let ok = session
        .respond_permission(
            "perm-1".into(),
            PermissionReply {
                decision: PermissionReplyDecision::AllowOnce,
                feedback: None,
                updated_input_json: Some(r#"{"command":"echo ok"}"#.into()),
            },
        )
        .await
        .unwrap();
    assert!(matches!(ok, WitResult::Ok(())));
    assert_eq!(session.has_pending_permission_for_test("perm-1").await, (false, 0));
    assert!(rx.try_recv().is_ok());
}

#[test]
fn claude_hard_tool_policy_blocks_before_emitting_permission_request() {
    let policy = ToolPolicySpec {
        allow_shell: false,
        allow_file_write: false,
        allowed_tools: vec![],
        disallowed_tools: vec!["WebFetch".into()],
        zf_bin_path: "/usr/local/bin/zf".into(),
    };
    assert!(check_tool_policy_hard_deny("WebFetch", &json!({}), &policy).is_some());
    assert!(
        check_tool_policy_hard_deny("Edit", &json!({"file_path": "a.rs"}), &policy).is_some()
    );
    assert!(
        check_tool_policy_hard_deny("Bash", &json!({"command": "rm -rf /tmp/x"}), &policy)
            .is_some()
    );
    // allow_shell=false 仍放行合法的纯 zf CLI 命令
    assert!(
        check_tool_policy_hard_deny("Bash", &json!({"command": "zf status"}), &policy).is_none()
    );
}

#[test]
fn claude_subagent_tracker_merges_out_of_order_provisional_and_guards_depth_and_cycles() {
    let mut tracker = ClaudeSubagentTracker::new();

    // 1. 乱序帧：子工具消息携带 parent_tool_use_id 先于 task_started 到达
    let (prov_sid, pre_evs) = tracker.resolve_parent_tool_use_id(Some("toolu_parent"), "t1");
    assert_eq!(prov_sid.as_deref(), Some("prov-toolu_parent"));
    assert_eq!(pre_evs.len(), 1);
    assert!(matches!(
        &pre_evs[0],
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "prov-toolu_parent" && s.replaces_provisional_id.is_none()
    ));

    // 2. 随后 task_started 携带规范 task_id 到达，必须原地替换 provisional_id
    let canonical_evs = tracker.handle_task_started(
        &json!({
            "type": "system",
            "subtype": "task_started",
            "task_id": "task-real-1",
            "tool_use_id": "toolu_parent",
            "description": "Code Reviewer"
        }),
        "t1",
    );
    assert!(canonical_evs.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "task-real-1"
                && s.replaces_provisional_id.as_deref() == Some("prov-toolu_parent")
                && s.title == "Code Reviewer"
    )));

    // 3. 嵌套子代理 + 防环深度 8 层限制校验
    let mut prev_call = "toolu_parent".to_string();
    for depth in 1..=(MAX_SUBAGENT_NESTING_DEPTH + 3) {
        let call = format!("toolu_nested_{depth}");
        tracker.register_subagent_tool_call(&call, Some(&prev_call), &json!({}));
        prev_call = call;
    }
    // 尝试将根指向最深节点制造环路，必须被安全拒绝而不发生死循环
    tracker.register_subagent_tool_call("toolu_parent", Some(&prev_call), &json!({}));
    let (deep_sid, _) = tracker.resolve_parent_tool_use_id(Some(&prev_call), "t1");
    assert!(deep_sid.is_some());

    // 4. 轮次结束时收口所有非终态且非 parked 子代理
    let orphans = tracker.finalize_turn_orphans("t1", false, false);
    assert!(orphans.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentFinished(f)
            if f.subagent_id == "task-real-1" && f.status == SubagentStatus::Stopped
    )));
}

#[test]
fn claude_capabilities_are_honest_v3() {
    let caps = claude_capabilities(true);
    assert_eq!(caps.transport, TransportMode::NativeStream);
    assert_eq!(caps.skill_delivery, SkillDeliveryMode::NativeRoots);
    assert!(caps.supports_live_permission_callback);
    assert!(caps.supports_user_input_callback);
    assert!(caps.supports_native_subagents);
    assert!(caps.supports_stop_subagent);
    assert!(caps.supports_live_option_update);
    assert!(caps.supports_compact);
    assert!(caps.supports_compact_instructions);
    assert!(caps.supports_context_usage);
    assert!(!caps.supports_orthogonal_plan);
    assert!(caps.supports_fork);
    assert_eq!(caps.rewind, RewindSupport::HistoryAndFiles);
    assert!(!caps.supports_staged_rewind);
    assert_eq!(caps.side_question, SideQuestionMode::Native);
    assert!(!caps.supports_turn_diff);
    assert!(!caps.supports_auto_compaction_toggle);
    assert!(!caps.supports_native_followup_queue);
    assert!(!caps.supports_queue_mode);
    assert!(caps.hooks.pre_tool_use);
    assert!(caps.hooks.pre_compact);
}

#[test]
fn claude_launch_single_token_mcp_and_prompt_file_and_0600_permissions() {
    let tmp = tempfile::tempdir().unwrap();
    let mut spec = base_open_spec(tmp.path());
    spec.system_prompt = "第一行\n第二行".into();

    let launch = prepare_claude_launch(&spec).unwrap();
    assert!(launch
        .args
        .iter()
        .any(|a| a.starts_with("--mcp-config=") && a.ends_with("claude-mcp.json")));
    assert!(launch.args.iter().any(|a| a == "--strict-mcp-config"));
    assert!(launch
        .args
        .iter()
        .any(|a| a == "--append-system-prompt-file"));
    assert!(launch
        .env
        .iter()
        .any(|(k, v)| k == "ZF_RUNTIME" && v == "claude"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [
            launch.mcp_config_path.as_ref().unwrap(),
            &launch.settings_path,
            launch.system_prompt_path.as_ref().unwrap(),
        ] {
            let mode = std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    // 验证空 stage_dir 的兜底临时目录创建与回收
    let mut empty_stage = base_open_spec(tmp.path());
    empty_stage.stage_dir = String::new();
    let launch2 = prepare_claude_launch(&empty_stage).unwrap();
    let fb = launch2.fallback_stage_dir.clone().unwrap();
    assert!(fb.is_dir());
    drop(FallbackStageGuard(Some(fb.clone())));
    assert!(!fb.exists());
}

#[test]
fn builds_stream_json_multimodal_payload_and_parses_commands_and_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("shot.png");
    let raw_png = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A];
    std::fs::write(&img_path, raw_png).unwrap();

    let bytes = build_claude_stream_json_user_line(
        "看看截图",
        &[AttachmentItem {
            name: "shot.png".into(),
            mime: "image/png".into(),
            path: img_path.display().to_string(),
            size_bytes: raw_png.len() as u64,
            is_image: true,
        }],
        "uuid-1",
        None,
    );
    let parsed: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(parsed["message"]["content"][0]["type"], "image");
    assert_eq!(
        parsed["message"]["content"][0]["source"]["data"],
        encode_base64(&raw_png)
    );
    assert_eq!(parsed["message"]["content"][1]["text"], "看看截图");

    let raw_cmds = vec![
        json!({ "name": "clear", "description": "Clear", "builtin": true }),
        json!({ "name": "/compact", "menuDescription": "Compact context", "builtin": true }),
        json!({ "name": "review", "description": "Review PR", "builtin": false }),
    ];
    let cmds = parse_claude_initialize_commands(Some(&raw_cmds));
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["compact", "review"]);

    let raw_xml = "<local-command-stdout>\x1b[32mContext &amp; Usage: 42%\x1b[0m</local-command-stdout>";
    let extracted = extract_xml_tag_contents(raw_xml, "local-command-stdout");
    assert_eq!(strip_ansi_codes(&extracted[0]), "Context & Usage: 42%");

    let settings = render_claude_settings_json(
        &[],
        &ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: vec!["Read".into()],
            disallowed_tools: vec![],
            zf_bin_path: String::new(),
        },
        &[],
    );
    assert_eq!(settings["env"]["ENABLE_TOOL_SEARCH"], "auto");

    let blocks = json!([{ "type": "text", "text": "ok" }]);
    assert_eq!(extract_tool_result_text(Some(&blocks)), "ok");

    // isMeta Skill 注入文本不可泄露为 Agent 文本
    let mut st_text = false;
    let mut st_think = false;
    let meta_msg = json!({
        "type": "user",
        "isMeta": true,
        "message": { "content": [{ "type": "text", "text": "Base directory for this skill" }] }
    });
    let (evs, saw_local) =
        parse_claude_message_events("user", &meta_msg, "t1", Some("sub-1"), &mut st_text, &mut st_think);
    assert!(!saw_local);
    assert!(evs.is_empty());
}

#[cfg(unix)]
struct ClaudeFakeAdapter {
    bin: PathBuf,
    env: Vec<EnvPair>,
}

#[cfg(unix)]
#[zpf_sdk::async_trait]
impl Adapter for ClaudeFakeAdapter {
    async fn probe(&self) -> Result<RuntimeInfo> {
        ClaudeRuntimeImpl
            .probe_with_config(Some(self.bin.display().to_string()), self.env.clone())
            .await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        ClaudeRuntimeImpl.probe_with_config(binary_path, env).await
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        ClaudeRuntimeImpl.probe_commands(cwd, binary_path, env).await
    }

    async fn open_session(&self, mut spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        spec.binary_path = Some(self.bin.display().to_string());
        ClaudeRuntimeImpl.open_session(spec).await
    }
}

/// 构造隔离的 Fake Claude `stream-json` CLI 脚本，覆盖完整双向控制协议：
/// - `initialize` 返回版本、模型与原生 5 档模式（并记录探测参数验证无用户 MCP/Hooks 污染）；
/// - 跨多轮保持进程存活（同一 PID 与 session_id）；
/// - `can_use_tool`（普通工具 / `ExitPlanMode` / `AskUserQuestion`）双向审批并落盘收到的 `control_response`；
/// - 嵌套 Subagent + 乱序帧（带 `parent_tool_use_id` 的子帧先于 `task_started` 到达）+ `stop_task`；
/// - `set_permission_mode`（支持阶梯降级测试）、`set_model`、`apply_flag_settings`、`interrupt`、`/compact`。
#[cfg(unix)]
fn write_fake_claude_cli(
    dir: &Path,
    cli_version: &str,
    reject_mode: Option<&str>,
    ignore_graceful_interrupt: bool,
) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.join("fake-claude");
    let args_log = dir.join("claude-args.log");
    let ctrl_log = dir.join("claude-ctrl.log");
    let pid_log = dir.join("claude-pids.log");
    let reject_mode_py = reject_mode
        .map(|s| format!("{s:?}"))
        .unwrap_or_else(|| "None".to_string());
    let ignore_int_py = if ignore_graceful_interrupt {
        "True"
    } else {
        "False"
    };

    let script = format!(
        r##"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
with open({args_log:?}, "a") as f:
    f.write(" ".join(args) + "\n")

if args == ["--version"]:
    print("claude {ver}")
    sys.exit(0)
if args == ["auth", "status"]:
    print(json.dumps({{"loggedIn": True, "email": "dev@example.com", "authMethod": "oauth"}}))
    sys.exit(0)

with open({pid_log:?}, "a") as f:
    f.write(str(os.getpid()) + "\n")

REJECT_MODE = {reject_mode_py}
IGNORE_GRACEFUL_INTERRUPT = {ignore_int_py}
SESSION_ID = f"claude-warm-{{os.getpid()}}"

def emit(obj):
    print(json.dumps(obj), flush=True)

def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

def handle_control(msg):
    rid = msg.get("request_id", "")
    req = msg.get("request", {{}})
    sub = req.get("subtype", "")
    log_ctrl(msg)
    if sub == "initialize":
        emit({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": rid,
                "response": {{
                    "claude_code_version": "{ver}",
                    "account": {{"email": "dev@example.com", "apiProvider": "anthropic"}},
                    "availablePermissionModes": ["default", "acceptEdits", "plan", "auto", "bypassPermissions"],
                    "commands": [
                        {{"name": "compact", "menuDescription": "Compact context", "builtin": True}}
                    ],
                    "models": [
                        {{"value": "claude-sonnet-4-5", "displayName": "Claude Sonnet 4.5", "supportedEffortLevels": ["low", "medium", "high"]}}
                    ]
                }}
            }}
        }})
    elif sub == "set_permission_mode":
        mode = req.get("mode", "")
        if REJECT_MODE and mode == REJECT_MODE:
            emit({{
                "type": "control_response",
                "response": {{"subtype": "error", "request_id": rid, "error": f"Policy forbids mode {{mode}}"}}
            }})
        else:
            emit({{
                "type": "control_response",
                "response": {{"subtype": "success", "request_id": rid, "response": {{"mode": mode}}}}
            }})
    elif sub == "set_model":
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": {{"model": req.get("model")}}}}
        }})
    elif sub == "apply_flag_settings":
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": {{}}}}
        }})
    elif sub == "stop_task":
        tid = req.get("task_id", "")
        emit({{"type": "system", "subtype": "task_notification", "task_id": tid, "status": "stopped"}})
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": {{"stopped": tid}}}}
        }})
    elif sub == "interrupt":
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": {{}}}}
        }})
    else:
        emit({{
            "type": "control_response",
            "response": {{"subtype": "error", "request_id": rid, "error": f"Unsupported subtype {{sub}}"}}
        }})

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mtype = msg.get("type")
    if mtype == "control_request":
        handle_control(msg)
        continue
    if mtype != "user":
        continue

    uuid_val = msg.get("uuid", "")
    content = msg.get("message", {{}}).get("content", [])
    prompt = ""
    if isinstance(content, list):
        for blk in content:
            if isinstance(blk, dict) and blk.get("type") == "text":
                prompt += blk.get("text", "")
    elif isinstance(content, str):
        prompt = content

    emit({{"type": "system", "subtype": "init", "session_id": SESSION_ID}})

    if prompt == "perm":
        emit({{
            "type": "control_request",
            "request_id": "cli-perm-1",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": {{"command": "echo ok"}},
                "permission_suggestions": [
                    {{"type": "addRules", "rules": [{{"toolName": "Bash"}}], "behavior": "allow", "destination": "userSettings"}}
                ]
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
            elif rep.get("type") == "control_request":
                handle_control(rep)
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "perm-done"}}}}}})
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "perm-done", "user_message_uuids": [uuid_val]}})

    elif prompt == "hard_deny":
        emit({{
            "type": "control_request",
            "request_id": "cli-hard-deny-1",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": {{"command": "echo forbidden"}}
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "hard-denied", "user_message_uuids": [uuid_val]}})

    elif prompt == "exit_plan":
        emit({{
            "type": "control_request",
            "request_id": "cli-plan-1",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "ExitPlanMode",
                "input": {{"plan": "# 架构方案\n- 步骤 1"}}
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "plan-reviewed", "user_message_uuids": [uuid_val]}})

    elif prompt == "ask_user":
        emit({{
            "type": "control_request",
            "request_id": "cli-ask-1",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "AskUserQuestion",
                "input": {{"questions": [{{"question": "选择环境", "options": [{{"label": "staging"}}]}}]}}
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "ask-done", "user_message_uuids": [uuid_val]}})

    elif prompt == "subagent":
        # 乱序帧：子工具帧携带 parent_tool_use_id 先于 task_started 到达，触发 provisional ID
        emit({{
            "type": "assistant",
            "parent_tool_use_id": "toolu_parent_1",
            "message": {{"content": [{{"type": "tool_use", "id": "toolu_inner_read", "name": "Read", "input": {{"file_path": "a.rs"}}}}]}}
        }})
        # 随后规范 task_started 到达，触发 replaces_provisional_id 原地合并
        emit({{
            "type": "system",
            "subtype": "task_started",
            "task_id": "task-parent-1",
            "tool_use_id": "toolu_parent_1",
            "description": "Parent Explorer"
        }})
        # 在父子代理内启动嵌套子代理（含 parent_tool_use_id 嵌套关联）
        emit({{
            "type": "assistant",
            "parent_tool_use_id": "toolu_parent_1",
            "message": {{"content": [{{"type": "tool_use", "id": "toolu_child_1", "name": "Agent", "input": {{"description": "Child Checker"}}}}]}}
        }})
        emit({{
            "type": "system",
            "subtype": "task_started",
            "task_id": "task-child-1",
            "tool_use_id": "toolu_child_1",
            "parent_tool_use_id": "toolu_parent_1",
            "description": "Child Checker"
        }})
        # 若测试触发 stop_subagent，等待 stop_task 控制帧或直接收口
        emit({{"type": "system", "subtype": "task_notification", "task_id": "task-child-1", "status": "completed", "summary": "child ok"}})
        emit({{"type": "system", "subtype": "task_notification", "task_id": "task-parent-1", "status": "completed", "summary": "parent ok"}})
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "subagent-done", "user_message_uuids": [uuid_val]}})

    elif prompt == "subagent_stoppable":
        emit({{
            "type": "system",
            "subtype": "task_started",
            "task_id": "task-stop-1",
            "tool_use_id": "toolu_stop_1",
            "description": "Stoppable Worker"
        }})
        for ctrl_raw in sys.stdin:
            cmsg = json.loads(ctrl_raw.strip())
            if cmsg.get("type") == "control_request":
                handle_control(cmsg)
                if cmsg.get("request", {{}}).get("subtype") == "stop_task":
                    break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "stopped-ok", "user_message_uuids": [uuid_val]}})

    elif prompt == "interrupt":
        for ctrl_raw in sys.stdin:
            cmsg = json.loads(ctrl_raw.strip())
            if cmsg.get("type") == "control_request":
                handle_control(cmsg)
                if cmsg.get("request", {{}}).get("subtype") == "interrupt" and not IGNORE_GRACEFUL_INTERRUPT:
                    emit({{"type": "result", "subtype": "interrupted", "is_error": False, "interrupted": True, "user_message_uuids": [uuid_val]}})
                    break

    elif prompt == "steer_merge":
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "first-part"}}}}}})
        for next_raw in sys.stdin:
            nmsg = json.loads(next_raw.strip())
            if nmsg.get("type") == "user":
                u2 = nmsg.get("uuid", "")
                log_ctrl(nmsg)
                emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "merged-steer"}}}}}})
                emit({{"type": "result", "subtype": "success", "is_error": False, "result": "merged-done", "user_message_uuids": [uuid_val, u2]}})
                break

    elif prompt.startswith("/compact"):
        emit({{"type": "system", "subtype": "status", "status": "compacting"}})
        emit({{"type": "system", "subtype": "compact_boundary", "compact_metadata": {{"trigger": "manual", "pre_tokens": 12000}}}})
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "", "user_message_uuids": [uuid_val]}})

    else:
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": f"reply:{{prompt}}"}}}}}})
        emit({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": f"reply:{{prompt}}",
            "usage": {{"input_tokens": 100, "output_tokens": 50, "cache_read_input_tokens": 20}},
            "modelUsage": {{"claude-sonnet-4-5": {{"inputTokens": 100, "outputTokens": 50, "cacheReadInputTokens": 20, "cacheCreationInputTokens": 0, "contextWindow": 200000}}}},
            "user_message_uuids": [uuid_val]
        }})
"##,
        args_log = args_log.display().to_string(),
        ctrl_log = ctrl_log.display().to_string(),
        pid_log = pid_log.display().to_string(),
        ver = cli_version,
        reject_mode_py = reject_mode_py,
        ignore_int_py = ignore_int_py,
    );

    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, args_log, ctrl_log, pid_log)
}

#[cfg(unix)]
#[tokio::test]
async fn claude_passes_full_v3_adapter_contract_suite_with_nested_and_provisional_merge() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (fake_bin, args_log, ctrl_log, pid_log) =
        write_fake_claude_cli(tmp.path(), "2.2.0", None, false);

    let isolated_env = vec![
        EnvPair {
            key: "CLAUDE_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        },
        EnvPair {
            key: "IS_SANDBOX".into(),
            value: "1".into(),
        },
    ];
    let adapter = ClaudeFakeAdapter {
        bin: fake_bin.clone(),
        env: isolated_env.clone(),
    };

    let mut open_spec = base_open_spec(&tmp.path().join("stage"));
    open_spec.cwd = tmp.path().display().to_string();
    open_spec.env = isolated_env;
    open_spec.mcp_servers.clear();
    open_spec.skill_roots.clear();
    open_spec.tool_policy.allow_shell = true;
    open_spec.tool_policy.allowed_tools.clear();
    open_spec.tool_policy.disallowed_tools.clear();

    let mut fixture = ContractFixture::new(
        open_spec,
        plain_turn("hello-1"),
        plain_turn("hello-2"),
        OptionPatch {
            model: Some("claude-sonnet-4-5".into()),
            reasoning_effort: Some("medium".into()),
            clear_reasoning_effort: false,
            permission_mode: Some("acceptEdits".into()),
            interaction_mode: None,
            extra_options: vec![],
        },
    );
    fixture.expected_permission_mode_ids = vec![
        "default".into(),
        "acceptEdits".into(),
        "plan".into(),
        "auto".into(),
        "bypassPermissions".into(),
    ];
    fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
    fixture.permission_turn = Some(plain_turn("perm"));
    fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
    fixture.subagent_turn = Some(plain_turn("subagent"));
    fixture.require_nested_subagent = true;
    fixture.require_provisional_merge = true;
    fixture.interrupt_turn = Some(plain_turn("interrupt"));

    run_adapter_contract_suite(&adapter, fixture)
        .await
        .expect("Claude 适配器必须通过全部 5 项 v3 标准契约校验");

    // 验证被动探测严格传了 --strict-mcp-config 与 --settings，且启动参数无 --permission-prompts none
    let logged_args = std::fs::read_to_string(&args_log).unwrap();
    assert!(!logged_args.contains("--permission-prompts none"));
    assert!(logged_args.contains("--strict-mcp-config"));

    // 验证 AllowSession 回传的 updatedPermissions.destination 被强改写为 "session"
    let ctrl_lines = std::fs::read_to_string(&ctrl_log).unwrap();
    let perm_resp: Value = ctrl_lines
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("type").and_then(Value::as_str) == Some("control_response"))
        .expect("应记录到发给 Claude 的 control_response");
    assert_eq!(
        perm_resp["response"]["response"]["updatedPermissions"][0]["destination"],
        "session"
    );

    // 确认多轮热会话期间仅有一个常驻进程服务连续 2 轮（pid_log 有 5 个契约测试会话 + 1 个 probe = 6，绝非每次 start_turn 增生）
    let pid_text = std::fs::read_to_string(&pid_log).unwrap();
    let pids: Vec<&str> = pid_text
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    assert!(
        pids.len() <= 7,
        "连续多轮不得重复冷启进程，记录的进程数异常: {}",
        pids.len()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn claude_exit_plan_deny_feedback_ask_user_stop_subagent_compact_and_stepped_options() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    // 模拟组织策略拒绝 `auto`，触发阶梯热切降级至 `acceptEdits`
    let (fake_bin, _args_log, ctrl_log, _pid_log) =
        write_fake_claude_cli(tmp.path(), "2.2.0", Some("auto"), false);

    let mut spec = base_open_spec(&tmp.path().join("stage"));
    spec.cwd = tmp.path().display().to_string();
    spec.binary_path = Some(fake_bin.display().to_string());
    spec.env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    spec.mcp_servers.clear();
    spec.skill_roots.clear();
    spec.tool_policy.allow_shell = true;
    spec.tool_policy.allowed_tools.clear();
    spec.tool_policy.disallowed_tools.clear();

    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 1. 阶梯热切：请求 auto 被拒绝后应自动降级到 acceptEdits 并发出 CapabilityDegraded
    let patch_res = session
        .update_options(
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some("auto".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(patch_res, WitResult::Ok(OptionUpdateOutcome::AppliedLive)));

    // 2. ExitPlanMode Plan 审批：携带 plan_markdown，拒绝时透传 feedback
    let t_plan = match session
        .start_turn(plain_turn("exit_plan"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(exit_plan) 失败: {e}"),
    };
    let mut saw_degraded = false;
    let mut saw_plan_md = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::CapabilityDegraded(msg) if msg.contains("stepped_down") => {
                saw_degraded = true;
            }
            AgentEvent::PermissionRequested(req) => {
                assert_eq!(req.tool_name, "ExitPlanMode");
                assert_eq!(req.tool_kind, "plan");
                assert!(req
                    .plan_markdown
                    .as_deref()
                    .is_some_and(|md| md.contains("架构方案")));
                saw_plan_md = true;
                let _ = session
                    .respond_permission(
                        req.request_id,
                        PermissionReply {
                            decision: PermissionReplyDecision::Deny,
                            feedback: Some("请补充回滚方案".into()),
                            updated_input_json: None,
                        },
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == t_plan => break,
            _ => {}
        }
    }
    assert!(saw_degraded, "权限模式阶梯降级应发射 CapabilityDegraded");
    assert!(saw_plan_md, "ExitPlanMode 必须携带 plan_markdown");

    // 3. AskUserQuestion 双向用户输入回调
    let t_ask = match session
        .start_turn(plain_turn("ask_user"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(ask_user) 失败: {e}"),
    };
    let mut answered = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::UserInputRequested(req) => {
                assert!(req.payload_json.contains("选择环境"));
                let res = session
                    .respond_user_input(
                        req.request_id,
                        r#"{"选择环境":"staging"}"#.into(),
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
                assert!(matches!(res, WitResult::Ok(())));
                answered = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == t_ask => break,
            _ => {}
        }
    }
    assert!(answered, "AskUserQuestion 应完成双向应答闭环");

    // 4. stop_subagent 单子代理终止
    let t_stop = match session
        .start_turn(plain_turn("subagent_stoppable"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(subagent_stoppable) 失败: {e}"),
    };
    let mut saw_stopped = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::SubagentStarted(s) if s.subagent_id == "task-stop-1" => {
                let res = session
                    .stop_subagent(s.subagent_id, InvokeOpts::default())
                    .await
                    .unwrap();
                assert!(matches!(res, WitResult::Ok(())));
            }
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "task-stop-1" && f.status == SubagentStatus::Stopped =>
            {
                saw_stopped = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == t_stop => break,
            _ => {}
        }
    }
    assert!(saw_stopped, "stop_subagent 必须将目标子代理收口为 Stopped");

    // 5. steer_turn 合并单 result + 陈旧 turn_id 的 interrupt_turn 必须被安全忽略
    let t_steer = match session
        .start_turn(plain_turn("steer_merge"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(steer_merge) 失败: {e}"),
    };
    // 陈旧 turn_id 的强制中断请求不可杀掉当前活跃轮次
    let stale = session
        .interrupt_turn("stale-turn-999".into(), true, InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(stale, WitResult::Ok(())));

    let mut steered = false;
    let mut saw_merged = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::TextDelta(t) if t.delta == "first-part" && !steered => {
                let sr = session
                    .steer_turn(t_steer.clone(), "补充约束".into(), vec![], InvokeOpts::default())
                    .await
                    .unwrap();
                assert!(matches!(sr, WitResult::Ok(())));
                steered = true;
            }
            AgentEvent::TextDelta(t) if t.delta == "merged-steer" => {
                saw_merged = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == t_steer => break,
            _ => {}
        }
    }
    assert!(steered && saw_merged);

    // 6. compact(instructions) 在同一热会话内完成上下文压缩
    let compact_res = session
        .compact(Some("保留接口定义".into()), InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(compact_res, WitResult::Ok(())));

    let _ = session.close(InvokeOpts::default()).await.unwrap();

    // 验证 deny 反馈与用户回答均已回传至 CLI
    let ctrl_raw = std::fs::read_to_string(&ctrl_log).unwrap();
    assert!(ctrl_raw.contains("请补充回滚方案"));
    assert!(ctrl_raw.contains("staging"));

    // 7. 专项验证：allow_shell=false 时硬性 tool_policy 必须在发射 PermissionRequested 前直接拒绝
    let mut hard_spec = base_open_spec(&tmp.path().join("stage-hard"));
    hard_spec.cwd = tmp.path().display().to_string();
    hard_spec.binary_path = Some(fake_bin.display().to_string());
    hard_spec.env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    hard_spec.mcp_servers.clear();
    hard_spec.skill_roots.clear();
    hard_spec.tool_policy.allow_shell = false;
    hard_spec.tool_policy.allowed_tools.clear();
    hard_spec.tool_policy.disallowed_tools.clear();

    let hard_session = match ClaudeRuntimeImpl.open_session(hard_spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session(hard_deny) 失败: {e}"),
    };
    let mut hrx = hard_session.events(InvokeOpts::default()).await.unwrap();
    let htid = match hard_session
        .start_turn(plain_turn("hard_deny"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(hard_deny) 失败: {e}"),
    };
    let mut emitted_perm = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), hrx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::PermissionRequested(_) => emitted_perm = true,
            AgentEvent::TurnCompleted(done) if done.turn_id == htid => break,
            _ => {}
        }
    }
    assert!(
        !emitted_perm,
        "allow_shell=false 命中硬性 tool_policy 时严禁发射 PermissionRequested"
    );
    let _ = hard_session.close(InvokeOpts::default()).await.unwrap();
    let ctrl_after_hard = std::fs::read_to_string(&ctrl_log).unwrap();
    let hard_resp: Value = ctrl_after_hard
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| {
            v.pointer("/response/request_id").and_then(Value::as_str) == Some("cli-hard-deny-1")
        })
        .expect("应立即回传硬拒绝 control_response");
    assert_eq!(hard_resp["response"]["response"]["behavior"], "deny");
}

#[cfg(unix)]
#[tokio::test]
async fn claude_old_cli_version_effort_returns_requires_restart_and_force_interrupt_kills_hung_turn()
{
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    // CLI 2.0.10 < 2.1.0 门限 + 忽略优雅中断测试二段强制终止
    let (fake_bin, _, _, _) = write_fake_claude_cli(tmp.path(), "2.0.10", None, true);

    let mut spec = base_open_spec(&tmp.path().join("stage"));
    spec.cwd = tmp.path().display().to_string();
    spec.binary_path = Some(fake_bin.display().to_string());
    spec.env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    spec.mcp_servers.clear();
    spec.skill_roots.clear();

    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let outcome = session
        .update_options(
            OptionPatch {
                model: None,
                reasoning_effort: Some("low".into()),
                clear_reasoning_effort: false,
                permission_mode: None,
                interaction_mode: None,
                extra_options: vec![],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(outcome, WitResult::Ok(OptionUpdateOutcome::RequiresRestart)),
        "旧版 CLI 切换 effort 应返回 RequiresRestart，实际: {outcome:?}"
    );

    // 验证二段强制终止
    let tid = match session
        .start_turn(plain_turn("interrupt"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    let _ = session
        .interrupt_turn(tid.clone(), true, InvokeOpts::default())
        .await
        .unwrap();
    let mut saw_int = false;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(ev, AgentEvent::TurnCompleted(ref t) if t.turn_id == tid && t.interrupted)
            || matches!(ev, AgentEvent::SessionEnded(_))
        {
            saw_int = true;
            break;
        }
    }
    assert!(saw_int);
    assert!(!session.health_check(InvokeOpts::default()).await.unwrap().alive);
}

#[tokio::test]
async fn probe_with_missing_override_never_fabricates_models() {
    let info = probe_claude_runtime(Some("Z:/definitely/missing/claude.exe"), &[]).await;
    if !info.online {
        assert_eq!(info.auth.state, AuthState::Unauthenticated);
        assert!(info.models.is_empty());
        assert_eq!(info.default_permission_mode.as_deref(), Some("default"));
    } else {
        assert!(info.binary_path.is_some());
    }
}

#[cfg(unix)]
fn write_claude_probe_fake(
    dir: &Path,
    name: &str,
    auth_stdout: Option<&str>,
    auth_exit: i32,
    init_response_json: &str,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join(name);
    let auth_out_py = auth_stdout
        .map(|s| format!("{s:?}"))
        .unwrap_or_else(|| "None".to_string());
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("claude 2.2.0")
    sys.exit(0)
if args == ["auth", "status"]:
    out = {auth_out_py}
    if out is not None:
        print(out)
    sys.exit({auth_exit})
init_resp = json.loads({init_resp:?})
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request" and msg.get("request", {{}}).get("subtype") == "initialize":
        print(json.dumps({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": msg.get("request_id", ""),
                "response": init_resp
            }}
        }}), flush=True)
"#,
        auth_out_py = auth_out_py,
        auth_exit = auth_exit,
        init_resp = init_response_json,
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[cfg(unix)]
#[tokio::test]
async fn claude_probe_exposes_fast_mode_option_only_when_initialize_declares_it() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];

    // 1. initialize 显式声明 fastMode: true 与精确 contextWindow/maxContextTokens。
    let with_fast_json = json!({
        "claude_code_version": "2.2.0",
        "account": {"email": "dev@example.com", "apiProvider": "anthropic"},
        "fastMode": true,
        "commands": [{"name": "compact", "builtin": true}],
        "models": [
            {
                "value": "claude-sonnet-4-5",
                "displayName": "Claude Sonnet 4.5",
                "contextWindow": 150000,
                "supportedEffortLevels": ["low", "high"]
            },
            {
                "value": "claude-opus-4-6",
                "displayName": "Claude Opus 4.6",
                "maxContextTokens": 500000,
                "supportedEffortLevels": ["medium"]
            },
            {
                "value": "claude-sonnet-4-5[1m]",
                "displayName": "Claude Sonnet 4.5 1M",
                "supportedEffortLevels": ["low"]
            }
        ]
    })
    .to_string();
    let bin_with_fast = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-fast",
        Some(r#"{"loggedIn": true, "email": "dev@example.com", "authMethod": "oauth"}"#),
        0,
        &with_fast_json,
    );
    let info_fast = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_with_fast.display().to_string()), env.clone())
        .await
        .unwrap();
    let sonnet = info_fast
        .models
        .iter()
        .find(|m| m.id == "claude-sonnet-4-5")
        .unwrap();
    assert_eq!(sonnet.context_window, 150_000, "应优先读取模型对象 contextWindow");
    let fast_opt = sonnet
        .options
        .iter()
        .find(|o| o.id == "fast_mode")
        .expect("initialize 声明 fastMode 时应暴露 fast_mode 选项");
    assert_eq!(fast_opt.kind, OptionKind::Boolean);
    assert_eq!(fast_opt.role, OptionRole::Speed);
    assert_eq!(fast_opt.current_value.as_deref(), Some("true"));

    let opus = info_fast
        .models
        .iter()
        .find(|m| m.id == "claude-opus-4-6")
        .unwrap();
    assert_eq!(opus.context_window, 500_000, "应优先读取模型对象 maxContextTokens");

    let sonnet_1m = info_fast
        .models
        .iter()
        .find(|m| m.id == "claude-sonnet-4-5[1m]")
        .unwrap();
    assert_eq!(sonnet_1m.context_window, 1_000_000, "缺少显式窗口字段时应回退到 [1m]");

    // 2. initialize 未声明 fastMode 时绝不虚构 fast_mode 选项。
    let without_fast_json = json!({
        "claude_code_version": "2.2.0",
        "account": {"email": "dev@example.com"},
        "models": [{"value": "claude-sonnet-4-5", "displayName": "Claude Sonnet 4.5"}]
    })
    .to_string();
    let bin_no_fast = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-no-fast",
        Some(r#"{"loggedIn": true}"#),
        0,
        &without_fast_json,
    );
    let info_no_fast = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_no_fast.display().to_string()), env.clone())
        .await
        .unwrap();
    assert!(info_no_fast
        .models
        .iter()
        .all(|m| m.options.iter().all(|o| o.id != "fast_mode")));

    // 3. initialize 显式 fastMode: false（即使同时带 fastModeState: "on"）亦不得误暴露。
    let false_fast_json = json!({
        "claude_code_version": "2.2.0",
        "fastMode": false,
        "fastModeState": "on",
        "models": [{"value": "claude-sonnet-4-5", "displayName": "Claude Sonnet 4.5"}]
    })
    .to_string();
    let bin_false_fast = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-false-fast",
        Some(r#"{"loggedIn": true}"#),
        0,
        &false_fast_json,
    );
    let info_false_fast = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_false_fast.display().to_string()), env)
        .await
        .unwrap();
    assert!(info_false_fast
        .models
        .iter()
        .all(|m| m.options.iter().all(|o| o.id != "fast_mode")));
}

#[cfg(unix)]
#[tokio::test]
async fn claude_update_options_handles_clear_reasoning_effort_and_fast_mode_live() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (fake_bin, _args_log, ctrl_log, _pid_log) =
        write_fake_claude_cli(tmp.path(), "2.2.0", None, false);

    let mut spec = base_open_spec(&tmp.path().join("stage"));
    spec.cwd = tmp.path().display().to_string();
    spec.binary_path = Some(fake_bin.display().to_string());
    spec.env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    spec.mcp_servers.clear();
    spec.skill_roots.clear();

    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let res = session
        .update_options(
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: true,
                permission_mode: None,
                interaction_mode: None,
                extra_options: vec![
                    OptionValue {
                        id: "fast_mode".into(),
                        value: "true".into(),
                    },
                    OptionValue {
                        id: " __zf_speed".into(),
                        value: "true".into(),
                    },
                ],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(res, WitResult::Ok(OptionUpdateOutcome::AppliedLive)));

    let mut turn = plain_turn("after-options");
    turn.extra_options_override = vec![OptionValue {
        id: "fast_mode".into(),
        value: "false".into(),
    }];
    let tid = match session.start_turn(turn, InvokeOpts::default()).await.unwrap() {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
            break;
        }
    }
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let raw_ctrl = std::fs::read_to_string(&ctrl_log).unwrap();
    let msgs: Vec<Value> = raw_ctrl
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    assert!(
        msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("apply_flag_settings")
                && m.pointer("/request/settings")
                    .and_then(|s| s.get("effortLevel"))
                    .is_some_and(Value::is_null)
        }),
        "clear_reasoning_effort 必须下发 apply_flag_settings {{ effortLevel: null }}: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("apply_flag_settings")
                && m.pointer("/request/settings/fastMode") == Some(&Value::Bool(true))
                && m.pointer("/request/settings/__zf_speed").is_none()
        }),
        "fast_mode 必须转为布尔 true 且剥离 __zf_* 合成项: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("apply_flag_settings")
                && m.pointer("/request/settings/fastMode") == Some(&Value::Bool(false))
        }),
        "start_turn 必须同步 extra_options_override 并转为布尔 false: {msgs:?}"
    );

    // 验证底层拒绝 apply_flag_settings 时 clear_reasoning_effort 返回 RequiresRestart。
    let err_bin = tmp.path().join("fake-claude-reject-flag");
    let err_script = r#"#!/usr/bin/env python3
import json, sys
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        rid = msg.get("request_id", "")
        sub = msg.get("request", {}).get("subtype", "")
        if sub == "initialize":
            print(json.dumps({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": {"claude_code_version": "2.2.0"}}}), flush=True)
        else:
            print(json.dumps({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "unsupported"}}), flush=True)
"#;
    std::fs::write(&err_bin, err_script).unwrap();
    std::fs::set_permissions(&err_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut err_spec = base_open_spec(&tmp.path().join("stage-err"));
    err_spec.cwd = tmp.path().display().to_string();
    err_spec.binary_path = Some(err_bin.display().to_string());
    err_spec.env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    err_spec.mcp_servers.clear();
    err_spec.skill_roots.clear();
    let err_session = match ClaudeRuntimeImpl.open_session(err_spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session(err) 失败: {e}"),
    };
    let err_res = err_session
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
        .unwrap();
    assert!(matches!(
        err_res,
        WitResult::Ok(OptionUpdateOutcome::RequiresRestart)
    ));
    let _ = err_session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn claude_probe_commands_merges_local_dot_claude_commands_and_classifies_mcp_prompts() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    let cwd = tmp.path().join("project");
    std::fs::create_dir_all(cfg_dir.join("commands")).unwrap();
    std::fs::create_dir_all(cwd.join(".claude/commands")).unwrap();

    std::fs::write(
        cfg_dir.join("commands/global.md"),
        "---\ndescription: Global helper\n---\nRun global task\n",
    )
    .unwrap();
    std::fs::write(
        cfg_dir.join("commands/review.md"),
        "---\ndescription: User review\n---\nUser review body\n",
    )
    .unwrap();
    std::fs::write(
        cwd.join(".claude/commands/review.md"),
        "---\ndescription: Project review\n---\nReview $ARGUMENTS\n",
    )
    .unwrap();

    let init_json = json!({
        "claude_code_version": "2.2.0",
        "commands": [
            {"name": "compact", "menuDescription": "Compact context", "builtin": true},
            {"name": "mcp__github__pr_summary", "description": "Summarize PR", "builtin": false}
        ]
    })
    .to_string();
    let bin = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-cmds",
        Some(r#"{"loggedIn": true}"#),
        0,
        &init_json,
    );
    let env = vec![EnvPair {
        key: "CLAUDE_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];

    let cmds = ClaudeRuntimeImpl
        .probe_commands(
            Some(cwd.display().to_string()),
            Some(bin.display().to_string()),
            env,
        )
        .await
        .unwrap();
    assert!(cmds.iter().any(|c| c.name == "compact"));
    let mcp_cmd = cmds
        .iter()
        .find(|c| c.name == "mcp__github__pr_summary")
        .expect("应保留 initialize 返回的 mcp__* 命令");
    assert_eq!(
        mcp_cmd.kind, "mcp_prompt",
        "mcp__* 命令必须归类为 mcp_prompt"
    );
    let review = cmds
        .iter()
        .find(|c| c.name == "review")
        .expect("应合并项目级 .claude/commands/review.md");
    assert_eq!(review.source.as_deref(), Some("project"));
    assert_eq!(review.description.as_deref(), Some("Project review"));
    assert!(review.insert_only);
    let global = cmds
        .iter()
        .find(|c| c.name == "global")
        .expect("应合并用户级 commands/global.md");
    assert_eq!(global.source.as_deref(), Some("user"));
}

#[cfg(unix)]
#[tokio::test]
async fn claude_auth_status_distinguishes_authenticated_unauthenticated_and_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("claude-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let base_env = vec![
        EnvPair {
            key: "CLAUDE_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        },
        // 显式置空覆写，防止宿主机 shell 环境变量影响离线认证测试判定。
        EnvPair {
            key: "ANTHROPIC_API_KEY".into(),
            value: String::new(),
        },
        EnvPair {
            key: "ANTHROPIC_AUTH_TOKEN".into(),
            value: String::new(),
        },
    ];
    let empty_init = json!({"claude_code_version": "2.2.0", "models": []}).to_string();

    // 1. 已登录
    let bin_ok = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-auth-ok",
        Some(r#"{"loggedIn": true, "email": "alice@example.com", "authMethod": "oauth"}"#),
        0,
        &empty_init,
    );
    let info_ok = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_ok.display().to_string()), base_env.clone())
        .await
        .unwrap();
    assert_eq!(info_ok.auth.state, AuthState::Authenticated);
    assert_eq!(info_ok.auth.auth_method.as_deref(), Some("oauth"));
    assert!(info_ok.auth.login_hint.is_none());

    // 2. 显式 loggedIn: false 且无 API Key -> Unauthenticated + login_hint
    let bin_unauth = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-auth-no",
        Some(r#"{"loggedIn": false}"#),
        0,
        &empty_init,
    );
    let info_unauth = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_unauth.display().to_string()), base_env.clone())
        .await
        .unwrap();
    assert_eq!(info_unauth.auth.state, AuthState::Unauthenticated);
    assert_eq!(
        info_unauth.auth.login_hint.as_deref(),
        Some("claude login")
    );

    // 3. 显式 loggedIn: false 但有 ANTHROPIC_API_KEY -> Authenticated
    let mut env_key = base_env.clone();
    env_key.push(EnvPair {
        key: "ANTHROPIC_API_KEY".into(),
        value: "sk-ant-test".into(),
    });
    let info_key = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_unauth.display().to_string()), env_key)
        .await
        .unwrap();
    assert_eq!(info_key.auth.state, AuthState::Authenticated);

    // 4. auth status 异常退出且无 API Key / account -> Unknown + login_hint
    let bin_err = write_claude_probe_fake(
        tmp.path(),
        "fake-claude-auth-err",
        Some("not-json"),
        1,
        &empty_init,
    );
    let info_err = ClaudeRuntimeImpl
        .probe_with_config(Some(bin_err.display().to_string()), base_env)
        .await
        .unwrap();
    assert_eq!(info_err.auth.state, AuthState::Unknown);
    assert_eq!(info_err.auth.login_hint.as_deref(), Some("claude login"));
}

#[test]
fn claude_merge_slash_commands_preserves_primary_insert_only_when_hint_present() {
    let primary = vec![SlashCommandDescriptor {
        name: "compact".into(),
        description: Some("Compact context".into()),
        argument_hint: Some("[focus]".into()),
        kind: "command".into(),
        source: Some("builtin".into()),
        aliases: Vec::new(),
        insert_only: false,
    }];
    let local = vec![SlashCommandDescriptor {
        name: "compact".into(),
        description: Some("Local compact".into()),
        argument_hint: Some("{{focus}}".into()),
        kind: "command".into(),
        source: Some("project".into()),
        aliases: Vec::new(),
        insert_only: true,
    }];
    let merged = crate::merge_slash_commands(primary, local);
    assert_eq!(merged.len(), 1);
    assert!(!merged[0].insert_only, "主命令已有 argument_hint 时不得被重复项翻转为 insert_only");
    assert_eq!(merged[0].argument_hint.as_deref(), Some("[focus]"));

    // 当主命令缺少 argument_hint 且被副项回填时，按规则继承 insert_only。
    let primary_missing_hint = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: Some("Deploy".into()),
        argument_hint: None,
        kind: "command".into(),
        source: Some("custom".into()),
        aliases: Vec::new(),
        insert_only: false,
    }];
    let local_with_hint = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: None,
        argument_hint: Some("{{env}}".into()),
        kind: "command".into(),
        source: Some("project".into()),
        aliases: Vec::new(),
        insert_only: true,
    }];
    let merged_fill = crate::merge_slash_commands(primary_missing_hint, local_with_hint);
    assert_eq!(merged_fill.len(), 1);
    assert_eq!(merged_fill[0].argument_hint.as_deref(), Some("{{env}}"));
    assert!(merged_fill[0].insert_only);
}

//! Pi Coding Agent `zeroflow:runtime@3.2.0` 原生能力专项测试（Mock `--mode rpc` stdio JSONL，零外网、零 `sleep`）。

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
#[cfg(unix)]
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, CompactionPhase, InteractionMode, QueueDeliveryMode, RewindAction,
    RewindRequest, SessionOpenSpec, SideQuestionRequest, ToolPolicySpec, TurnRequest,
};
use zf_contracts::zeroflow_runtime::types::{RewindSupport, SideQuestionMode};
use zf_runtime_kit::contract_test::validate_runtime_v3_2_capabilities;
#[cfg(unix)]
use zpf_codec::WitResult;
#[cfg(unix)]
use zpf_sdk::InvokeOpts;

use crate::pi_capabilities;
#[cfg(unix)]
use crate::session_v3::PiWarmSession;

#[cfg(unix)]
fn base_open_spec(cwd: &Path, stage_dir: &Path, mock_bin: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "magpie/gpt-5".into(),
        reasoning_effort: Some("medium".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: Some(mock_bin.display().to_string()),
        extra_args: vec![],
        system_prompt: "你是代码助手".into(),
        env: vec![],
        mcp_servers: vec![],
        hooks: vec![],
        skill_roots: vec![],
        tool_policy: ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: vec![],
            disallowed_tools: vec![],
            zf_bin_path: "/bin/zf".into(),
        },
        resume_session_id: None,
    }
}

#[cfg(unix)]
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

#[cfg(unix)]
fn write_mock_pi_native_rpc(dir: &Path, name: &str, rpc_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
stats_tokens=12345
stale_stats_id=""
hold_next_stats=0
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","command":"get_state","success":true,"data":{{"sessionFile":"/tmp/pi-native-main.jsonl","model":{{"contextWindow":200000}}}}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{{"type":"response","id":"%s","command":"get_commands","success":true,"data":{{"commands":[]}}}}\n' "$id"
      ;;
    *'"type":"get_session_stats"'*)
      if [ "$hold_next_stats" = "1" ]; then
        stale_stats_id="$id"
        hold_next_stats=0
        printf '{{"type":"agent_end","willRetry":false}}\n'
      else
        printf '{{"type":"response","id":"%s","command":"get_session_stats","success":true,"data":{{"contextTokens":%s,"contextWindow":200000,"tokens":{{"input":8000,"output":4345,"cacheRead":1000,"cacheWrite":200}}}}}}\n' "$id" "$stats_tokens"
      fi
      ;;
    *'"type":"set_auto_compaction"'*)
      printf '{{"type":"response","id":"%s","command":"set_auto_compaction","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"compact"'*)
      if [ -n "$stale_stats_id" ]; then
        # 在压缩开始后才返回上一轮的陈旧 stats（999999），验证世代计数必须丢弃该过期快照
        printf '{{"type":"response","id":"%s","command":"get_session_stats","success":true,"data":{{"contextTokens":999999,"contextWindow":200000}}}}\n' "$stale_stats_id"
        stale_stats_id=""
      fi
      stats_tokens=4200
      printf '{{"type":"response","id":"%s","command":"compact","success":true,"data":{{"summary":"手动压缩完成","tokensBefore":60000,"tokensAfter":4200}}}}\n' "$id"
      ;;
    *'"type":"follow_up"'*)
      printf '{{"type":"response","id":"%s","command":"follow_up","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"set_steering_mode"'*)
      printf '{{"type":"response","id":"%s","command":"set_steering_mode","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"set_follow_up_mode"'*)
      printf '{{"type":"response","id":"%s","command":"set_follow_up_mode","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"clear_queue"'*)
      printf '{{"type":"response","id":"%s","command":"clear_queue","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"navigate_tree"'*)
      printf '{{"type":"response","id":"%s","command":"navigate_tree","success":true,"data":{{"cancelled":false}}}}\n' "$id"
      ;;
    *'"type":"fork"'*)
      printf '{{"type":"response","id":"%s","command":"fork","success":true,"data":{{"sessionFile":"/tmp/pi-forked-branch.jsonl","cancelled":false}}}}\n' "$id"
      ;;
    *'"type":"abort"'*)
      printf '{{"type":"response","id":"%s","command":"abort","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_end","willRetry":false}}\n'
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","command":"prompt","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      case "$line" in
        *'"message":"AUTO_COMPACT_TURN"'*)
          printf '{{"type":"auto_compaction_start","reason":"threshold","tokensBefore":150000}}\n'
          stats_tokens=18000
          printf '{{"type":"auto_compaction_end","aborted":false,"result":{{"summary":"自动压缩已摘要历史","tokensBefore":150000,"tokensAfter":18000}}}}\n'
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"auto-compacted"}}}}\n'
          printf '{{"type":"turn_end","entryId":"entry-auto-1","message":{{"usage":{{"input":200,"output":100}}}}}}\n'
          printf '{{"type":"agent_end","willRetry":false}}\n'
          ;;
        *'"message":"STALE_STATS_TURN"'*)
          hold_next_stats=1
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"turn1-done"}}}}\n'
          printf '{{"type":"turn_end","entryId":"entry-stale-1","message":{{"usage":{{"input":100,"output":50}}}}}}\n'
          ;;
        *'"message":"BUSY_TURN"'*)
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"pi-working"}}}}\n'
          ;;
        *)
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"pi-ok"}}}}\n'
          printf '{{"type":"turn_end","entryId":"entry-turn-1","message":{{"usage":{{"input":12,"output":8,"cacheRead":2}}}}}}\n'
          printf '{{"type":"agent_end","willRetry":false}}\n'
          ;;
      esac
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

#[test]
fn pi_capabilities_match_v3_2_contract() {
    let caps = pi_capabilities(true, true);
    validate_runtime_v3_2_capabilities(&caps).expect("Pi 3.2.0 能力声明必须满足契约不变量");
    assert_eq!(caps.rewind, RewindSupport::HistoryOnly);
    assert!(!caps.supports_staged_rewind);
    assert!(caps.supports_fork);
    assert_eq!(caps.side_question, SideQuestionMode::EphemeralFork);
    assert!(caps.supports_native_followup_queue);
    assert!(caps.supports_queue_mode);
    assert!(caps.supports_auto_compaction_toggle);
    assert!(!caps.supports_turn_diff);
    assert!(caps.supports_compact);
    assert!(caps.supports_compact_instructions);
}

#[test]
fn pi_parse_session_stats_usage_rejects_empty_payload_and_allows_explicit_zero() {
    use serde_json::json;

    // 空载荷或仅含窗口上限、不含任何显式 token 字段时必须返回 None，严禁捏造 used_tokens=0
    assert!(
        crate::native_ops::parse_session_stats_usage(&json!({}), 200_000).is_none(),
        "空 stats 载荷不得捏造 used_tokens=0"
    );
    assert!(
        crate::native_ops::parse_session_stats_usage(&json!({ "contextWindow": 200_000 }), 200_000)
            .is_none(),
        "仅含 contextWindow 不含 token 字段时不得捏造 used_tokens=0"
    );

    // 显式返回 0 时必须合法产出快照
    let explicit_zero = crate::native_ops::parse_session_stats_usage(
        &json!({ "contextTokens": 0, "contextWindow": 200_000 }),
        0,
    )
    .expect("显式 contextTokens=0 必须产出快照");
    assert_eq!(explicit_zero.used_tokens, 0);
    assert_eq!(explicit_zero.context_window, 200_000);

    let explicit_io_zero = crate::native_ops::parse_session_stats_usage(
        &json!({ "tokens": { "input": 0, "output": 0 } }),
        128_000,
    )
    .expect("显式 tokens.input/output=0 必须产出快照");
    assert_eq!(explicit_io_zero.used_tokens, 0);
    assert_eq!(explicit_io_zero.context_window, 128_000);
}

#[cfg(unix)]
#[tokio::test]
async fn pi_refreshes_context_usage_via_get_session_stats_after_turn_end() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-stats", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(plain_turn("hello"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };

    let mut cp_opt = None;
    let mut usage_opt = None;
    let mut saw_done = false;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(cp) => cp_opt = Some(cp),
            AgentEvent::ContextUsage(u) => usage_opt = Some(u),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => saw_done = true,
            _ => {}
        }
        if saw_done && usage_opt.is_some() {
            break;
        }
    }

    let cp = cp_opt.expect("turn_end 携带 entryId 时必须发射 CheckpointRecorded");
    assert_eq!(cp.checkpoint_id, "entry-turn-1");
    assert_eq!(cp.turn_id, tid);
    assert!(!cp.includes_files);

    let snap = usage_opt.expect("turn_end 后必须通过 get_session_stats 发射精确 ContextUsage");
    assert_eq!(snap.used_tokens, 12345);
    assert_eq!(snap.context_window, 200000);
    assert_eq!(snap.cache_read_tokens, 1000);
    assert_eq!(snap.cache_write_tokens, 200);

    let log_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(log_text.contains(r#""type":"get_session_stats""#));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_drops_stale_get_session_stats_when_epoch_advances() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-epoch", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 1. 触发 STALE_STATS_TURN：mock 挂起旧 get_session_stats，收到后再发 agent_end
    let tid = match session
        .start_turn(plain_turn("STALE_STATS_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
            break;
        }
    }

    // 2. 发起 compact：mock 先吐旧轮次延迟 stats(999999)，再返回 compact 成功并响应新 stats(4200)
    let cmp_res = session.compact(None, InvokeOpts::default()).await.unwrap();
    assert!(matches!(cmp_res, WitResult::Ok(())), "compact 失败: {cmp_res:?}");

    let mut seen_used = Vec::new();
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if let AgentEvent::ContextUsage(u) = ev {
            seen_used.push(u.used_tokens);
            if u.used_tokens == 4200 {
                break;
            }
        }
    }
    assert!(
        !seen_used.contains(&999999),
        "过期世代的 get_session_stats 快照(999999) 必须被丢弃，实际收到: {seen_used:?}"
    );
    assert_eq!(seen_used.last().copied(), Some(4200));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_supports_auto_compaction_toggle_and_compaction_status() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-autocompact", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 1. set_auto_compaction(false) 下发原生 RPC
    let toggle_off = session
        .set_auto_compaction(false, InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(toggle_off, WitResult::Ok(())));
    let log_after_toggle = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(log_text_contains_line_with(
        &log_after_toggle,
        &[r#""type":"set_auto_compaction""#, r#""enabled":false"#]
    ));

    // 2. 触发含 auto_compaction_start / auto_compaction_end 的轮次
    let tid = match session
        .start_turn(plain_turn("AUTO_COMPACT_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };
    let mut phases = Vec::new();
    let mut completed_summary = None;
    let mut completed_tokens = (None, None);
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CompactionStatus(st) => {
                phases.push(st.phase);
                if st.phase == CompactionPhase::Completed {
                    completed_summary = st.summary;
                    completed_tokens = (st.pre_tokens, st.post_tokens);
                }
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    assert_eq!(phases, vec![CompactionPhase::Started, CompactionPhase::Completed]);
    assert_eq!(completed_summary.as_deref(), Some("自动压缩已摘要历史"));
    assert_eq!(completed_tokens, (Some(150000), Some(18000)));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_followup_and_configure_queue_send_native_rpc() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-queue", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());

    // 空跟进消息必返 Err
    let empty_fu = session
        .enqueue_followup("   ".into(), vec![], InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(empty_fu, WitResult::Err(ref m) if !m.trim().is_empty()));

    // 正常跟进队列与队列策略配置
    let fu_ok = session
        .enqueue_followup("完成后顺便跑一遍单测".into(), vec![], InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(fu_ok, WitResult::Ok(())));

    let cfg_ok = session
        .configure_queue(
            Some(QueueDeliveryMode::All),
            Some(QueueDeliveryMode::OneAtATime),
            true,
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(cfg_ok, WitResult::Ok(())));

    let log_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(log_text_contains_line_with(
        &log_text,
        &[r#""type":"follow_up""#, r#""message":"完成后顺便跑一遍单测""#]
    ));
    assert!(log_text_contains_line_with(
        &log_text,
        &[r#""type":"set_steering_mode""#, r#""mode":"all""#]
    ));
    assert!(log_text_contains_line_with(
        &log_text,
        &[r#""type":"set_follow_up_mode""#, r#""mode":"one-at-a-time""#]
    ));
    assert!(log_text_contains_line_with(&log_text, &[r#""type":"clear_queue""#]));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_rewind_navigate_tree_rejects_revert_files_and_fork_sends_entry_id() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-rewind-fork", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 消耗初始 SessionBound 事件
    let initial_bound = match tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        Some(Ok(AgentEvent::SessionBound(sid))) => sid,
        other => panic!("首个事件应为 SessionBound，实际: {other:?}"),
    };
    assert_eq!(initial_bound, "/tmp/pi-native-main.jsonl");

    let cp = CheckpointRef {
        checkpoint_id: "entry-42".into(),
        turn_id: "pi-turn-2".into(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };

    // 1. revert_files=true 必返 Err
    let err_files = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp.clone()),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(err_files, WitResult::Err(ref m) if !m.trim().is_empty()));

    // 2. Stage / Unrevert / Commit 必返 Err
    for action in [
        RewindAction::Stage,
        RewindAction::Unrevert,
        RewindAction::Commit,
    ] {
        let res = session
            .rewind(
                RewindRequest {
                    action,
                    checkpoint: Some(cp.clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(res, WitResult::Err(ref m) if !m.trim().is_empty()));
    }

    // 3. 空 checkpoint / 空 checkpoint_id 必返 Err
    assert!(matches!(
        session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: None,
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(CheckpointRef {
                        checkpoint_id: " ".into(),
                        turn_id: "pi-turn-2".into(),
                        user_message_id: None,
                        fingerprint: None,
                        occurrence: None,
                        includes_files: false,
                    }),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));

    // 4. 合法 rewind 发 navigate_tree
    let rw_res = match session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp.clone()),
                revert_files: false,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("Pi rewind 失败: {e}"),
    };
    assert!(!rw_res.files_reverted);
    assert!(!rw_res.staged);
    assert!(rw_res.reverted_files.is_empty());

    // 5. fork 发 entryId 并返回新分支路径，且绝不污染父会话 SessionBound
    let fork_res = match session
        .fork(
            zf_contracts::zeroflow_runtime::types::ForkRequest {
                at_checkpoint: Some(cp),
                ephemeral: true,
                model_override: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("Pi fork 失败: {e}"),
    };
    assert_eq!(fork_res.session_id, "/tmp/pi-forked-branch.jsonl");
    assert!(fork_res.ephemeral);

    let log_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(log_text_contains_line_with(
        &log_text,
        &[r#""type":"navigate_tree""#, r#""targetId":"entry-42""#]
    ));
    assert!(log_text_contains_line_with(
        &log_text,
        &[r#""type":"fork""#, r#""entryId":"entry-42""#]
    ));

    // 关闭并排空剩余事件，确认 fork 未在父会话上误发 SessionBound("/tmp/pi-forked-branch.jsonl")
    let _ = session.close(InvokeOpts::default()).await.unwrap();
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if let AgentEvent::SessionBound(sid) = &ev {
            assert_ne!(
                sid, "/tmp/pi-forked-branch.jsonl",
                "fork 绝不得污染父会话的 SessionBound"
            );
        }
        if matches!(ev, AgentEvent::SessionEnded(_)) {
            break;
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn pi_rewind_and_compact_reject_during_busy_turn_and_closing() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-busy", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(plain_turn("BUSY_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(ev, AgentEvent::TextDelta(c) if c.delta == "pi-working") {
            break;
        }
    }

    let cp = CheckpointRef {
        checkpoint_id: "entry-1".into(),
        turn_id: tid.clone(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };

    // 运行中调用 rewind 与 compact 必返 Err，且 busy 保持 true
    assert!(matches!(
        session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp.clone()),
                    revert_files: false,
                },
                InvokeOpts::default()
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session.compact(None, InvokeOpts::default()).await.unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    let health = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(health.alive && health.busy, "并发 rewind/compact 被拒后不得误清 busy");

    // 中断后空闲态 rewind 必须成功，关闭会话后再次调用必返 Err
    let _ = session
        .interrupt_turn(tid.clone(), false, InvokeOpts::default())
        .await
        .unwrap();
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
            break;
        }
    }
    let idle_rewind = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp.clone()),
                revert_files: false,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(idle_rewind, WitResult::Ok(ref r) if !r.files_reverted));

    let _ = session.close(InvokeOpts::default()).await.unwrap();

    assert!(matches!(
        session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp),
                    revert_files: false,
                },
                InvokeOpts::default()
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_falls_back_to_get_entries_when_turn_end_omits_entry_id() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let mock_bin = tmp.path().join("mock-pi-entries");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionFile":"/tmp/pi-entries.jsonl","model":{"contextWindow":128000}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"commands":[]}}\n' "$id"
      ;;
    *'"type":"get_session_stats"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"contextTokens":3200}}\n' "$id"
      ;;
    *'"type":"get_entries"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"entries":[{"id":"ent-old"},{"id":"ent-latest"}]}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{}}\n' "$id"
      # 故意在 message.id 中放入供应商消息 ID，但无 entryId；必须忽略 message.id 并回退到 get_entries
      printf '{"type":"turn_end","message":{"id":"msg_provider_raw_999","usage":{"input":10,"output":5}}}\n'
      printf '{"type":"agent_end","willRetry":false}\n'
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(plain_turn("no-entry"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };

    let mut cp_opt = None;
    let mut usage_opt = None;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(cp) => cp_opt = Some(cp),
            AgentEvent::ContextUsage(u) => usage_opt = Some(u),
            _ => {}
        }
        if cp_opt.is_some() && usage_opt.is_some() {
            break;
        }
    }

    let cp = cp_opt.expect("turn_end 缺省 entryId 时应回退 get_entries 捕获最新锚点");
    assert_eq!(cp.checkpoint_id, "ent-latest");
    assert_eq!(cp.turn_id, tid);
    assert!(!cp.includes_files);

    let snap = usage_opt.expect("应结合 get_state 缓存的真实 contextWindow 发射 ContextUsage");
    assert_eq!(snap.used_tokens, 3200);
    assert_eq!(snap.context_window, 128000);

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_compact_blocks_concurrent_start_turn_rewind_and_second_compact() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let release_fifo = tmp.path().join("pi-release.fifo");
    let mut mkfifo = tokio::process::Command::new("mkfifo");
    zf_runtime_kit::proc::configure_isolated_command(&mut mkfifo);
    assert!(mkfifo.arg(&release_fifo).status().await.unwrap().success());

    let mock_bin = tmp.path().join("mock-pi-hold-compact");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-hold.jsonl","model":{{"contextWindow":200000}}}}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"commands":[]}}}}\n' "$id"
      ;;
    *'"type":"get_session_stats"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"contextTokens":1500,"contextWindow":200000}}}}\n' "$id"
      ;;
    *'"type":"compact"'*)
      IFS= read -r _release < "{release_fifo}"
      printf '{{"type":"response","id":"%s","success":true,"data":{{"summary":"ok"}}}}\n' "$id"
      ;;
  esac
done
"#,
        release_fifo = release_fifo.display(),
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = Arc::new(AgentSession::local(
        PiWarmSession::open(spec, mock_bin).await.unwrap(),
    ));
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let sess_for_compact = Arc::clone(&session);
    let compact_task = tokio::spawn(async move {
        sess_for_compact
            .compact(None, InvokeOpts::default())
            .await
            .unwrap()
    });

    // 等待 CompactionStatus(Started) 确认 PiExclusiveOpGuard 已持有
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(
            ev,
            AgentEvent::CompactionStatus(ref st) if st.phase == CompactionPhase::Started
        ) {
            break;
        }
    }

    let h_mid = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h_mid.alive && h_mid.busy, "compact 执行期间 busy 必须为 true");

    let cp = CheckpointRef {
        checkpoint_id: "entry-x".into(),
        turn_id: "pi-turn-1".into(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };
    assert!(matches!(
        session
            .start_turn(plain_turn("blocked"), InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session.compact(None, InvokeOpts::default()).await.unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .fork(
                zf_contracts::zeroflow_runtime::types::ForkRequest {
                    at_checkpoint: None,
                    ephemeral: true,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(
        session.health_check(InvokeOpts::default()).await.unwrap().busy,
        "并发拒绝路径严禁误清 busy"
    );

    tokio::fs::write(&release_fifo, b"go\n").await.unwrap();
    let res = tokio::time::timeout(Duration::from_secs(5), compact_task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, WitResult::Ok(())));

    let h_done = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h_done.alive && !h_done.busy, "compact 完成后 busy 必须归位为 false");

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_unsupported_v3_2_methods_return_err() {
    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_native_rpc(tmp.path(), "mock-pi-unsup", &rpc_log);

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());

    assert!(matches!(
        session.get_session_diff(InvokeOpts::default()).await.unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .ask_side_question(
                SideQuestionRequest {
                    question: "什么是所有权".into(),
                    history: vec![],
                },
                InvokeOpts::default()
            )
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
fn log_text_contains_line_with(log_text: &str, needles: &[&str]) -> bool {
    log_text
        .lines()
        .any(|line| needles.iter().all(|needle| line.contains(needle)))
}

#[cfg(unix)]
#[tokio::test]
async fn pi_late_orphan_or_cancelled_response_never_rebinds_parent_session() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let mock_bin = tmp.path().join("mock-pi-late-rebind");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionFile":"/tmp/pi-parent-origin.jsonl","model":{"contextWindow":200000}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"commands":[]}}\n' "$id"
      ;;
    *'"type":"navigate_tree"'*)
      # 1. 先吐一条超时迟到且无 command 字段的伪孤儿 fork 响应（未知 id）
      printf '{"type":"response","id":"pi-req-expired-999","success":true,"data":{"sessionFile":"/tmp/pi-late-orphan-fork.jsonl"}}\n'
      # 2. 再吐一条带 cancelled=true 的响应（即便携带 sessionFile 也不得重绑父会话）
      printf '{"type":"response","id":"%s","success":true,"data":{"cancelled":true,"sessionFile":"/tmp/pi-cancelled-nav.jsonl"}}\n' "$id"
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let first_bound = match tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        Some(Ok(AgentEvent::SessionBound(sid))) => sid,
        other => panic!("首个事件应为初始 SessionBound，实际: {other:?}"),
    };
    assert_eq!(first_bound, "/tmp/pi-parent-origin.jsonl");

    // navigate_tree 返回 cancelled=true -> 必须返回 Err，且期间吐出的孤儿响应和取消响应均不得污染 SessionBound
    let nav_res = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(CheckpointRef {
                    checkpoint_id: "ent-1".into(),
                    turn_id: "pi-turn-1".into(),
                    user_message_id: None,
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                revert_files: false,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(nav_res, WitResult::Err(ref m) if !m.trim().is_empty()));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if let AgentEvent::SessionBound(sid) = &ev {
            panic!("超时孤儿响应或被取消响应严禁触发父会话 SessionBound，误绑为: {sid}");
        }
        if matches!(ev, AgentEvent::SessionEnded(_)) {
            break;
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn pi_slash_compact_and_live_set_model_update_context_window_and_epoch() {
    use std::os::unix::fs::PermissionsExt;
    use zf_contracts::zeroflow_runtime::types::{OptionPatch, OptionUpdateOutcome};

    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let mock_bin = tmp.path().join("mock-pi-slash-compact");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionFile":"/tmp/pi-slash.jsonl","model":{"contextWindow":128000}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"commands":[]}}\n' "$id"
      ;;
    *'"type":"set_model"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"contextWindow":512000}}\n' "$id"
      ;;
    *'"type":"compact"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"summary":"斜杠压缩完成","tokensBefore":90000,"tokensAfter":6400}}\n' "$id"
      ;;
    *'"type":"get_session_stats"'*)
      # 故意省略 contextWindow，验证从 set_model 响应更新的 512000 窗口生效
      printf '{"type":"response","id":"%s","success":true,"data":{"contextTokens":6400}}\n' "$id"
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = base_open_spec(tmp.path(), &stage, &mock_bin);
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let upd = session
        .update_options(
            OptionPatch {
                model: Some("magpie/gpt-5-large".into()),
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: None,
                interaction_mode: None,
                extra_options: vec![],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(upd, WitResult::Ok(OptionUpdateOutcome::AppliedLive)));

    let tid = match session
        .start_turn(plain_turn("/compact 保留关键协议"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("斜杠 /compact 失败: {e}"),
    };

    let mut phases = Vec::new();
    let mut usage_opt = None;
    let mut saw_done = false;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CompactionStatus(st) => phases.push(st.phase),
            AgentEvent::ContextUsage(u) => usage_opt = Some(u),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => saw_done = true,
            _ => {}
        }
        if saw_done && usage_opt.is_some() {
            break;
        }
    }
    assert_eq!(phases, vec![CompactionPhase::Started, CompactionPhase::Completed]);
    let snap = usage_opt.expect("/compact 完成后应刷新 ContextUsage");
    assert_eq!(snap.used_tokens, 6400);
    assert_eq!(
        snap.context_window, 512_000,
        "set_model 热切成功后缓存的新 contextWindow(512000) 必须生效"
    );

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

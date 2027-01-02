//! OpenAI Codex `zeroflow:runtime@3.2.0` 原生能力专项测试（Mock `app-server` stdio JSON-RPC，零外网、零 `sleep`）。

#[cfg(unix)]
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;

#[cfg(unix)]
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
#[cfg(unix)]
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, CompactionPhase, EnvPair, ForkRequest, InteractionMode,
    QueueDeliveryMode, RewindAction, RewindRequest, SessionOpenSpec, SideQuestionRequest,
    ToolPolicySpec, TurnRequest,
};
use zf_contracts::zeroflow_runtime::types::{RewindSupport, SideQuestionMode};
use zf_runtime_kit::contract_test::validate_runtime_v3_2_capabilities;
#[cfg(unix)]
use zpf_codec::WitResult;
#[cfg(unix)]
use zpf_sdk::InvokeOpts;

use crate::codex_capabilities;
#[cfg(unix)]
use crate::session_v3::CodexWarmSession;
#[cfg(unix)]
use crate::shared_server::SharedAppServerPool;

#[cfg(unix)]
fn base_open_spec(cwd: &Path, stage_dir: &Path, fake_home: &Path, mock_bin: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "gpt-5".into(),
        reasoning_effort: Some("medium".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: Some(mock_bin.display().to_string()),
        extra_args: vec![],
        system_prompt: "你是架构师".into(),
        env: vec![EnvPair {
            key: "CODEX_HOME".into(),
            value: fake_home.display().to_string(),
        }],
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
fn write_mock_codex_native_server(dir: &Path, name: &str, rpc_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
thr_seq=0
turn_seq=0
fork_seq=0
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock-codex-native","version":"0.120.0"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[]}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      thr_seq=$((thr_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_nat_%s"}}}}}}\n' "$id" "$thr_seq"
      ;;
    *'"method":"turn/start"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_seq=$((turn_seq + 1))
      trn="trn_${{tid}}_${{turn_seq}}"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"%s"}}}}}}\n' "$id" "$trn"
      printf '{{"jsonrpc":"2.0","method":"turn/started","params":{{"threadId":"%s","turn":{{"id":"%s"}}}}}}\n' "$tid" "$trn"
      case "$line" in
        *'"text":"DIFF_TURN"'*)
          printf '{{"jsonrpc":"2.0","method":"turn/diff/updated","params":{{"threadId":"%s","turnId":"%s","diff":"diff --git a/src/lib.rs b/src/lib.rs\\n--- a/src/lib.rs\\n+++ b/src/lib.rs\\n@@ -1,2 +1,3 @@\\n-let a = 1;\\n+let a = 2;\\n+let b = 3;\\ndiff --git a/src/new.rs b/src/new.rs\\nnew file mode 100644\\n--- /dev/null\\n+++ b/src/new.rs\\n@@ -0,0 +1 @@\\n+pub fn ok() {{}}"}}}}\n' "$tid" "$trn"
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"diff-done"}}}}\n' "$tid"
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
          ;;
        *'"text":"BUSY_TURN"'*)
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"still-running"}}}}\n' "$tid"
          ;;
        *)
          printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"threadId":"%s","delta":"ok"}}}}\n' "$tid"
          printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
          ;;
      esac
      ;;
    *'"method":"turn/interrupt"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      trn=$(printf "%s" "$line" | sed -n 's/.*"turnId":"\([^"]*\)".*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"interrupted"}}}}}}\n' "$tid" "$trn"
      ;;
    *'"method":"thread/revert"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      btid=$(printf "%s" "$line" | sed -n 's/.*"beforeTurnId":"\([^"]*\)".*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"reverted":true}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"thread/reverted","params":{{"threadId":"%s","beforeTurnId":"%s"}}}}\n' "$tid" "$btid"
      ;;
    *'"method":"thread/fork"'*)
      fork_seq=$((fork_seq + 1))
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_fork_%s"}}}}}}\n' "$id" "$fork_seq"
      ;;
    *'"method":"thread/compact/start"'*)
      tid=$(printf "%s" "$line" | sed -n 's/.*"threadId":"\([^"]*\)".*/\1/p')
      turn_seq=$((turn_seq + 1))
      trn="trn_cmp_${{turn_seq}}"
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"%s"}}}}}}\n' "$id" "$trn"
      printf '{{"jsonrpc":"2.0","method":"thread/compacted","params":{{"threadId":"%s","turnId":"%s","summary":"已保留核心架构上下文","preTokens":64000,"postTokens":12000}}}}\n' "$tid" "$trn"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":"%s","turn":{{"id":"%s","status":"completed"}}}}}}\n' "$tid" "$trn"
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
fn codex_capabilities_match_v3_2_contract() {
    let caps = codex_capabilities(true);
    validate_runtime_v3_2_capabilities(&caps).expect("Codex 3.2.0 能力声明必须满足契约不变量");
    assert_eq!(caps.rewind, RewindSupport::HistoryOnly);
    assert!(!caps.supports_staged_rewind);
    assert!(caps.supports_fork);
    assert_eq!(caps.side_question, SideQuestionMode::EphemeralFork);
    assert!(caps.supports_turn_diff);
    assert!(caps.supports_compact);
    assert!(!caps.supports_compact_instructions);
    assert!(!caps.supports_auto_compaction_toggle);
    assert!(!caps.supports_native_followup_queue);
    assert!(!caps.supports_queue_mode);
}

#[cfg(unix)]
#[tokio::test]
async fn codex_emits_turn_diff_and_caches_for_get_session_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-diff", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 初始尚无轮次 diff 时必须返回 Ok(None)
    let initial = session.get_session_diff(InvokeOpts::default()).await.unwrap();
    assert!(
        matches!(initial, WitResult::Ok(None)),
        "初始 get_session_diff 应为 Ok(None)，实际: {initial:?}"
    );

    let local_tid = match session
        .start_turn(plain_turn("DIFF_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };

    let mut recorded_cp = None;
    let mut emitted_diff = None;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(cp) => recorded_cp = Some(cp),
            AgentEvent::TurnDiff(diff) => emitted_diff = Some(diff),
            AgentEvent::TurnCompleted(done) if done.turn_id == local_tid => break,
            AgentEvent::TurnFailed(fail) if fail.turn_id == local_tid => {
                panic!("轮次意外失败: {:?}", fail.error);
            }
            _ => {}
        }
    }

    let cp = recorded_cp.expect("turn/started 必须发射 CheckpointRecorded");
    assert_eq!(cp.checkpoint_id, "trn_thr_nat_1_1");
    assert_eq!(cp.turn_id, local_tid);
    assert!(!cp.includes_files);

    let diff_ev = emitted_diff.expect("turn/diff/updated 必须发射 AgentEvent::TurnDiff");
    assert_eq!(diff_ev.turn_id, "trn_thr_nat_1_1");
    assert!(!diff_ev.is_cumulative);
    assert!(diff_ev.unified_diff.as_deref().is_some_and(|s| s.contains("src/lib.rs")));
    assert_eq!(diff_ev.files.len(), 2);
    assert_eq!(diff_ev.files[0].path, "src/lib.rs");
    assert_eq!(diff_ev.files[0].status, "modified");
    assert_eq!((diff_ev.files[0].additions, diff_ev.files[0].deletions), (2, 1));
    assert_eq!(diff_ev.files[1].path, "src/new.rs");
    assert_eq!(diff_ev.files[1].status, "added");
    assert_eq!((diff_ev.files[1].additions, diff_ev.files[1].deletions), (1, 0));

    // get_session_diff() 必须返回与事件一致的缓存快照
    let cached = match session.get_session_diff(InvokeOpts::default()).await.unwrap() {
        WitResult::Ok(Some(d)) => d,
        other => panic!("get_session_diff 应返回缓存 TurnDiffEvent，实际: {other:?}"),
    };
    assert_eq!(cached.turn_id, diff_ev.turn_id);
    assert_eq!(cached.unified_diff, diff_ev.unified_diff);
    assert_eq!(cached.is_cumulative, diff_ev.is_cumulative);
    assert_eq!(cached.files.len(), diff_ev.files.len());
    assert_eq!(cached.files[0].path, diff_ev.files[0].path);
    assert_eq!(cached.files[1].path, diff_ev.files[1].path);

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_rewind_calls_thread_revert_and_rejects_revert_files() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-rewind", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 先跑一轮带 diff 的轮次，产生 checkpoint 与缓存 diff
    let local_tid = match session
        .start_turn(plain_turn("DIFF_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };
    let mut cp_opt = None;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(cp) => cp_opt = Some(cp),
            AgentEvent::TurnCompleted(done) if done.turn_id == local_tid => break,
            _ => {}
        }
    }
    let cp = cp_opt.expect("应捕获 CheckpointRef");
    assert!(matches!(
        session.get_session_diff(InvokeOpts::default()).await.unwrap(),
        WitResult::Ok(Some(_))
    ));

    // 1. revert_files=true 必返 Err，且不得下发 thread/revert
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
        assert!(
            matches!(res, WitResult::Err(ref m) if !m.trim().is_empty()),
            "不支持两阶段回退动作 {action:?} 必须返回 Err"
        );
    }

    // 3. 空 checkpoint 或空 checkpoint_id 必返 Err
    let err_none = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: None,
                revert_files: false,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(err_none, WitResult::Err(ref m) if !m.trim().is_empty()));

    let err_empty = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(CheckpointRef {
                    checkpoint_id: "   ".into(),
                    turn_id: local_tid.clone(),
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
    assert!(matches!(err_empty, WitResult::Err(ref m) if !m.trim().is_empty()));

    let before_rpc_log = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(
        !before_rpc_log.contains("thread/revert"),
        "非法参数被拒前绝不得发送 thread/revert"
    );

    // 4. 合法 revert_files=false 发 thread/revert 并等待 thread/reverted，且清空过期 diff 缓存
    let ok_res = match session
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
        WitResult::Err(e) => panic!("合法 rewind 失败: {e}"),
    };
    assert!(!ok_res.files_reverted);
    assert!(!ok_res.staged);
    assert!(ok_res.reverted_files.is_empty());

    let after_rpc_log = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(after_rpc_log.contains(r#""method":"thread/revert""#));
    assert!(after_rpc_log.contains(r#""threadId":"thr_nat_1""#));
    assert!(after_rpc_log.contains(r#""beforeTurnId":"trn_thr_nat_1_1""#));

    // 回退后过期 latest_turn_diff 缓存必须清空
    let diff_after = session.get_session_diff(InvokeOpts::default()).await.unwrap();
    assert!(
        matches!(diff_after, WitResult::Ok(None)),
        "Codex rewind 成功后必须清空过期 latest_turn_diff，实际: {diff_after:?}"
    );

    let health = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(health.alive && !health.busy);

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_rewind_rejects_during_busy_turn_and_closing() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-busy", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(plain_turn("BUSY_TURN"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("{e}"),
    };
    let mut cp_opt = None;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(cp) => cp_opt = Some(cp),
            AgentEvent::TextDelta(c) if c.delta == "still-running" => break,
            _ => {}
        }
    }
    let cp = cp_opt.expect("BUSY_TURN 应记录 checkpoint");

    // 轮次运行中发起 rewind 必返 Err，且不得误清 busy
    let busy_res = session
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
    assert!(matches!(busy_res, WitResult::Err(ref m) if !m.trim().is_empty()));
    let health = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(health.alive && health.busy, "并发 rewind 被拒后不得误清 busy");

    // 优雅中断后关闭会话，关闭态 rewind 必返 Err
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
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let closed_res = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp),
                revert_files: false,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(closed_res, WitResult::Err(ref m) if !m.trim().is_empty()));
}

#[cfg(unix)]
#[tokio::test]
async fn codex_fork_passes_before_turn_id_and_ephemeral() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-fork", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );

    let fork_res = match session
        .fork(
            ForkRequest {
                at_checkpoint: Some(CheckpointRef {
                    checkpoint_id: "trn_anchor_7".into(),
                    turn_id: "codex-turn-7".into(),
                    user_message_id: None,
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                ephemeral: true,
                model_override: Some("gpt-5-mini".into()),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("Codex fork 失败: {e}"),
    };
    assert_eq!(fork_res.session_id, "thr_fork_1");
    assert!(fork_res.ephemeral);

    let log_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(log_text.contains(r#""method":"thread/fork""#));
    assert!(log_text.contains(r#""threadId":"thr_nat_1""#));
    assert!(log_text.contains(r#""beforeTurnId":"trn_anchor_7""#));
    assert!(log_text.contains(r#""ephemeral":true"#));
    assert!(log_text.contains(r#""model":"gpt-5-mini""#));

    // 无效空 checkpoint_id 必返 Err
    let bad_fork = session
        .fork(
            ForkRequest {
                at_checkpoint: Some(CheckpointRef {
                    checkpoint_id: "  ".into(),
                    turn_id: "t".into(),
                    user_message_id: None,
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                ephemeral: false,
                model_override: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(bad_fork, WitResult::Err(ref m) if !m.trim().is_empty()));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_compact_emits_started_and_completed_on_thread_compacted() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-compact", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // supports_compact_instructions=false 时传非空指令必须返回 Err
    let rej_inst = session
        .compact(Some("保留 SQL 变更".into()), InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(rej_inst, WitResult::Err(ref m) if !m.trim().is_empty()));

    // 无指令压缩成功并按序发射 Started -> Completed（无重复）
    let cmp_res = session.compact(None, InvokeOpts::default()).await.unwrap();
    assert!(matches!(cmp_res, WitResult::Ok(())), "compact 失败: {cmp_res:?}");

    let mut phases = Vec::new();
    let mut completed_ev = None;
    let mut saw_turn_done = false;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CompactionStatus(st) => {
                phases.push(st.phase);
                if st.phase == CompactionPhase::Completed {
                    completed_ev = Some(st);
                }
            }
            AgentEvent::TurnCompleted(_) => {
                saw_turn_done = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_turn_done);
    assert_eq!(
        phases,
        vec![CompactionPhase::Started, CompactionPhase::Completed],
        "压缩必须按序发射一次 Started 与一次 Completed"
    );
    let comp = completed_ev.expect("应收到 Completed 事件");
    assert_eq!(comp.summary.as_deref(), Some("已保留核心架构上下文"));
    assert_eq!(comp.pre_tokens, Some(64000));
    assert_eq!(comp.post_tokens, Some(12000));

    let health = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(health.alive && !health.busy);

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codex_unsupported_v3_2_methods_return_err() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_codex_native_server(tmp.path(), "mock-codex-unsup", &rpc_log);

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    );

    assert!(matches!(
        session
            .enqueue_followup("next".into(), vec![], InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .configure_queue(Some(QueueDeliveryMode::All), None, false, InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .set_auto_compaction(false, InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(ref m) if !m.trim().is_empty()
    ));
    assert!(matches!(
        session
            .ask_side_question(
                SideQuestionRequest {
                    question: "什么是闭包".into(),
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
#[tokio::test]
async fn codex_rewind_blocks_concurrent_start_turn_compact_and_second_rewind() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let fake_home = tmp.path().join("codex-home");
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&fake_home).unwrap();
    std::fs::create_dir_all(&stage_dir).unwrap();
    let release_fifo = tmp.path().join("release.fifo");
    let mut mkfifo = tokio::process::Command::new("mkfifo");
    zf_runtime_kit::proc::configure_isolated_command(&mut mkfifo);
    assert!(mkfifo.arg(&release_fifo).status().await.unwrap().success());

    let mock_bin = tmp.path().join("mock-codex-hold-revert");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock-codex-hold","version":"0.120.0"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"data":[]}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_hold_1"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/revert"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"reverted":true}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"error","params":{{"threadId":"thr_hold_1","message":"REVERT_IN_FLIGHT"}}}}\n'
      IFS= read -r _release < "{release_fifo}"
      printf '{{"jsonrpc":"2.0","method":"thread/reverted","params":{{"threadId":"thr_hold_1","beforeTurnId":"trn_hold"}}}}\n'
      ;;
  esac
done
"#,
        release_fifo = release_fifo.display(),
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let pool = Arc::new(SharedAppServerPool::new());
    let spec = base_open_spec(tmp.path(), &stage_dir, &fake_home, &mock_bin);
    let session = Arc::new(AgentSession::local(
        CodexWarmSession::open_with_pool(spec, mock_bin.display().to_string(), pool)
            .await
            .unwrap(),
    ));
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let cp = CheckpointRef {
        checkpoint_id: "trn_hold".into(),
        turn_id: "codex-turn-1".into(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };

    let sess_for_rewind = Arc::clone(&session);
    let cp_for_rewind = cp.clone();
    let rewind_task = tokio::spawn(async move {
        sess_for_rewind
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp_for_rewind),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
    });

    // 等待 mock 确认已进入 thread/revert 阶段
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        if matches!(ev, AgentEvent::Warning(ref msg) if msg == "REVERT_IN_FLIGHT") {
            break;
        }
    }

    let h_mid = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h_mid.alive && h_mid.busy, "rewind 执行期间 busy 必须为 true");

    // 并发 start_turn / compact / 第二个 rewind / fork 必须全部被拒绝且不破坏 busy
    assert!(matches!(
        session
            .start_turn(plain_turn("concurrent"), InvokeOpts::default())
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
                ForkRequest {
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
    let h_still_busy = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h_still_busy.busy, "并发拒绝路径严禁误清 busy");

    // 放行 thread/reverted 通知
    tokio::fs::write(&release_fifo, b"go\n").await.unwrap();
    let res = tokio::time::timeout(Duration::from_secs(5), rewind_task)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(res, WitResult::Ok(ref r) if !r.files_reverted));

    let h_done = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h_done.alive && !h_done.busy, "rewind 完成后 busy 必须归位为 false");

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

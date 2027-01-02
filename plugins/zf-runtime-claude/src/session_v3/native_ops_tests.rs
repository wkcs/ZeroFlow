//! `session_v3::native_ops` 原生文件检查点回滚、分叉、支线问答与上下文刷新单元测试。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use zf_contracts::zeroflow_runtime::adapter::Adapter;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, EnvPair, ForkRequest, InteractionMode, QueueDeliveryMode,
    RewindAction, RewindRequest, RewindSupport, SessionOpenSpec, SideQuestionMode,
    SideQuestionRequest, SideQuestionTurn, ToolPolicySpec, TurnRequest,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::{claude_capabilities, ClaudeRuntimeImpl};

fn mk_open_spec(stage_dir: &Path, cwd: &Path, bin: &Path, cfg_dir: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "claude-sonnet-4-5".into(),
        reasoning_effort: None,
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: Vec::new(),
        binary_path: Some(bin.display().to_string()),
        extra_args: Vec::new(),
        system_prompt: String::new(),
        env: vec![EnvPair {
            key: "CLAUDE_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        }],
        mcp_servers: Vec::new(),
        hooks: Vec::new(),
        skill_roots: Vec::new(),
        tool_policy: ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            zf_bin_path: String::new(),
        },
        resume_session_id: None,
    }
}

fn mk_turn(prompt: &str) -> TurnRequest {
    TurnRequest {
        prompt: prompt.into(),
        attachments: Vec::new(),
        model_override: None,
        reasoning_effort_override: None,
        permission_mode_override: None,
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    }
}

/// 构造支持 Phase 3A 原生协议（`enableFileCheckpointing`、`rewind_files`、`--rewind-files`、
/// `--fork-session`、`--resume-session-at`、`side_question`、`get_context_usage`）的隔离 Fake Claude CLI。
#[cfg(unix)]
fn write_native_ops_fake_claude(
    dir: &Path,
    include_auto_compact_in_usage: bool,
) -> (PathBuf, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.join("fake-claude-native-ops");
    let args_log = dir.join("native-args.log");
    let ctrl_log = dir.join("native-ctrl.log");
    let ac_flag = if include_auto_compact_in_usage {
        "True"
    } else {
        "False"
    };

    let script = format!(
        r##"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(json.dumps(args) + "\n")

def emit(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

INCLUDE_AC = {ac_flag}

# 冷态 `--rewind-files <uuid> --resume <sid>`
if "--rewind-files" in args:
    idx = args.index("--rewind-files")
    target_uuid = args[idx + 1] if idx + 1 < len(args) else ""
    emit({{
        "canRewind": True,
        "filesChanged": ["src/cold.rs"],
        "summary": f"cold-rewound:{{target_uuid}}"
    }})
    sys.exit(0)

# 原生 `--fork-session --resume <sid> [--resume-session-at <uuid>] [--model <m>]`
if "--fork-session" in args:
    resume_id = ""
    if "--resume" in args:
        i = args.index("--resume")
        resume_id = args[i + 1] if i + 1 < len(args) else ""
    at_uuid = ""
    if "--resume-session-at" in args:
        i = args.index("--resume-session-at")
        at_uuid = args[i + 1] if i + 1 < len(args) else ""
    new_sid = f"forked-{{resume_id}}-{{at_uuid}}" if at_uuid else f"forked-{{resume_id}}-latest"
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        if msg.get("type") == "control_request":
            rid = msg.get("request_id", "")
            log_ctrl(msg)
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{
                        "claude_code_version": "2.2.0",
                        "session_id": new_sid
                    }}
                }}
            }})
            emit({{"type": "system", "subtype": "init", "session_id": new_sid}})
            sys.exit(0)
    emit({{"type": "system", "subtype": "init", "session_id": new_sid}})
    sys.exit(0)

SESSION_ID = f"claude-native-{{os.getpid()}}"

def handle_control(msg):
    rid = msg.get("request_id", "")
    req = msg.get("request", {{}})
    sub = req.get("subtype", "")
    log_ctrl(msg)
    if sub == "initialize":
        resp = {{
            "claude_code_version": "2.2.0",
            "session_id": SESSION_ID,
            "availablePermissionModes": ["default", "acceptEdits", "plan"],
            "commands": [{{"name": "compact", "builtin": True}}],
            "models": [{{"value": "claude-sonnet-4-5", "displayName": "Claude Sonnet 4.5"}}]
        }}
        if INCLUDE_AC:
            resp["autoCompactThreshold"] = 160000
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": resp}}
        }})
    elif sub == "rewind_files":
        uid = req.get("user_message_id", "")
        if uid == "missing-cp":
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{"canRewind": False, "error": "No file checkpoint found"}}
                }}
            }})
        else:
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{
                        "canRewind": True,
                        "filesChanged": ["src/main.rs", "src/lib.rs"],
                        "summary": f"hot-rewound:{{uid}}"
                    }}
                }}
            }})
    elif sub == "side_question":
        q = req.get("question", "")
        hist = req.get("history", [])
        emit({{
            "type": "control_response",
            "response": {{
                "subtype": "success",
                "request_id": rid,
                "response": {{
                    "answer": f"btw-answer:{{q}}:hist={{len(hist)}}",
                    "model_id": "claude-haiku-4-5"
                }}
            }}
        }})
    elif sub == "get_context_usage":
        resp = {{
            "totalTokens": 42000,
            "maxTokens": 200000,
            "categories": [
                {{"name": "System prompt", "tokens": 5000}},
                {{"name": "Messages", "tokens": 37000}}
            ]
        }}
        if INCLUDE_AC:
            resp["autoCompactThreshold"] = 165000
        emit({{
            "type": "control_response",
            "response": {{"subtype": "success", "request_id": rid, "response": resp}}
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
    u_uuid = msg.get("uuid", "u-default")
    content = msg.get("message", {{}}).get("content", [])
    prompt = ""
    if isinstance(content, list):
        for blk in content:
            if isinstance(blk, dict) and blk.get("type") == "text":
                prompt += blk.get("text", "")
    elif isinstance(content, str):
        prompt = content

    init_frame = {{"type": "system", "subtype": "init", "session_id": SESSION_ID}}
    if INCLUDE_AC:
        init_frame["autoCompactThreshold"] = 160000
    emit(init_frame)
    emit({{
        "type": "user",
        "uuid": u_uuid,
        "message": {{"role": "user", "content": [{{"type": "text", "text": prompt}}]}}
    }})

    if prompt == "hold_turn":
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "turn-in-progress"}}}}}})
        for inner_raw in sys.stdin:
            inner_raw = inner_raw.strip()
            if not inner_raw:
                continue
            imsg = json.loads(inner_raw)
            if imsg.get("type") == "control_request":
                handle_control(imsg)
            elif imsg.get("type") == "user":
                u2 = imsg.get("uuid", "")
                emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "turn-finished"}}}}}})
                emit({{
                    "type": "result",
                    "subtype": "success",
                    "is_error": False,
                    "result": "turn-finished",
                    "user_message_uuids": [u_uuid, u2]
                }})
                break
    elif prompt == "exit_after_turn":
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": "bye"}}}}}})
        emit({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": "bye",
            "user_message_uuids": [u_uuid]
        }})
        sys.exit(0)
    else:
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": f"ok:{{prompt}}"}}}}}})
        emit({{
            "type": "result",
            "subtype": "success",
            "is_error": False,
            "result": f"ok:{{prompt}}",
            "modelUsage": {{
                "claude-sonnet-4-5": {{
                    "inputTokens": 1000,
                    "outputTokens": 500,
                    "cacheReadInputTokens": 200,
                    "cacheCreationInputTokens": 100,
                    "contextWindow": 200000
                }}
            }},
            "user_message_uuids": [u_uuid]
        }})
"##,
        args_log = args_log.display().to_string(),
        ctrl_log = ctrl_log.display().to_string(),
        ac_flag = ac_flag,
    );

    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, args_log, ctrl_log)
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_files_control_request_and_history_only_fork_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (bin, args_log, ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

    let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 先执行一轮拿到真实 CheckpointRecorded(uuid) 与 SessionBound(sid)
    let tid = match session
        .start_turn(mk_turn("edit-files"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    let mut bound_sid = None;
    let mut captured_cp: Option<CheckpointRef> = None;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::SessionBound(sid) => bound_sid = Some(sid),
            AgentEvent::CheckpointRecorded(cp) => captured_cp = Some(cp),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    let sid = bound_sid.expect("应绑定真实 session_id");
    let cp = captured_cp.expect("应捕获 user 帧 uuid 作为文件检查点");
    assert!(cp.includes_files);
    let cp_uuid = cp.user_message_id.clone().expect("应包含 user_message_id");

    // 1. 严格拒绝两阶段暂存动作（Stage / Unrevert / Commit）
    for forbidden in [
        RewindAction::Stage,
        RewindAction::Unrevert,
        RewindAction::Commit,
    ] {
        let res = session
            .rewind(
                RewindRequest {
                    action: forbidden,
                    checkpoint: Some(cp.clone()),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(res, WitResult::Err(ref msg) if !msg.trim().is_empty()),
            "必须拒绝不支持的暂存回退动作 {forbidden:?}，实际: {res:?}"
        );
    }

    // 2. 热态 revert_files=true：发送 control_request { subtype: "rewind_files", user_message_id }
    let hot_res = match session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp.clone()),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("热态 rewind_files 失败: {e}"),
    };
    assert!(hot_res.files_reverted, "热态回退必须返回 files_reverted=true");
    assert!(!hot_res.staged);
    assert_eq!(hot_res.reverted_files, vec!["src/main.rs", "src/lib.rs"]);
    assert_eq!(
        hot_res.new_session_id.as_deref(),
        Some(format!("forked-{sid}-{cp_uuid}").as_str())
    );

    // 验证当 CLI 明确返回 canRewind=false 时返回 Err 而非伪造成功
    let missing_res = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(CheckpointRef {
                    checkpoint_id: "missing-cp".into(),
                    turn_id: tid.clone(),
                    user_message_id: Some("missing-cp".into()),
                    fingerprint: None,
                    occurrence: None,
                    includes_files: true,
                }),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(missing_res, WitResult::Err(ref msg) if msg.contains("No file checkpoint")),
        "canRewind=false 必须返回明确 Err: {missing_res:?}"
    );

    // 3. revert_files=false：仅走 --fork-session --resume <id> --resume-session-at <uuid>
    let hist_res = match session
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
        WitResult::Err(e) => panic!("仅历史回退失败: {e}"),
    };
    assert!(!hist_res.files_reverted, "revert_files=false 必须返回 files_reverted=false");
    assert_eq!(
        hist_res.new_session_id.as_deref(),
        Some(format!("forked-{sid}-{cp_uuid}").as_str())
    );
    assert!(hist_res.reverted_files.is_empty());

    // 校验控制日志包含 rewind_files 且携带精确 user_message_id
    let ctrl_text = std::fs::read_to_string(&ctrl_log).unwrap();
    let ctrl_msgs: Vec<Value> = ctrl_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    assert!(
        ctrl_msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("rewind_files")
                && m.pointer("/request/user_message_id").and_then(Value::as_str)
                    == Some(cp_uuid.as_str())
        }),
        "应发送 rewind_files 控制请求: {ctrl_msgs:?}"
    );

    // 4. 冷态回退：待子进程自然退出后，revert_files=true 必须走隔离 `claude --rewind-files <uuid> --resume <id>`
    let exit_tid = match session
        .start_turn(mk_turn("exit_after_turn"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(exit_after_turn) 失败: {e}"),
    };
    let mut exit_cp: Option<CheckpointRef> = None;
    let mut saw_ended = false;
    while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
    {
        match ev {
            AgentEvent::CheckpointRecorded(c) if c.turn_id == exit_tid => exit_cp = Some(c),
            AgentEvent::SessionEnded(_) => {
                saw_ended = true;
                break;
            }
            _ => {}
        }
    }
    assert!(saw_ended, "mock 子进程应在轮次后退出以进入冷态");
    let cold_cp = exit_cp.expect("应捕获冷态测试轮次检查点");
    let cold_uuid = cold_cp.user_message_id.clone().unwrap();

    let cold_res = match session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cold_cp),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("冷态 --rewind-files 回退失败: {e}"),
    };
    assert!(cold_res.files_reverted);
    assert_eq!(cold_res.reverted_files, vec!["src/cold.rs"]);
    assert_eq!(
        cold_res.new_session_id.as_deref(),
        Some(format!("forked-{sid}-{cold_uuid}").as_str())
    );

    let args_text = std::fs::read_to_string(&args_log).unwrap();
    let invocations: Vec<Vec<String>> = args_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Vec<String>>(l).ok())
        .collect();
    assert!(
        invocations.iter().any(|argv| {
            argv.windows(2).any(|w| w[0] == "--rewind-files" && w[1] == cold_uuid)
                && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
        }),
        "冷态回退必须调用 --rewind-files <uuid> --resume <id>: {invocations:?}"
    );
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn fork_spawns_isolated_claude_fork_session_and_extracts_new_id() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (bin, args_log, _ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

    let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(mk_turn("base"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    let mut bound_sid = None;
    let mut cp = None;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::SessionBound(sid) => bound_sid = Some(sid),
            AgentEvent::CheckpointRecorded(c) => cp = Some(c),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    let sid = bound_sid.expect("应绑定 session_id");
    let cp = cp.expect("应捕获 checkpoint");
    let cp_uuid = cp.user_message_id.clone().unwrap();

    // 1. 不带 checkpoint 从最新状态分叉
    let latest_fork = match session
        .fork(
            ForkRequest {
                at_checkpoint: None,
                ephemeral: false,
                model_override: Some("claude-opus-4-6".into()),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("最新状态 fork 失败: {e}"),
    };
    assert_eq!(latest_fork.session_id, format!("forked-{sid}-latest"));
    assert!(!latest_fork.ephemeral);

    // 2. 带 checkpoint 附加 --resume-session-at <uuid>
    let at_fork = match session
        .fork(
            ForkRequest {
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
        WitResult::Err(e) => panic!("按点 fork 失败: {e}"),
    };
    assert_eq!(at_fork.session_id, format!("forked-{sid}-{cp_uuid}"));
    assert!(at_fork.ephemeral);

    let args_text = std::fs::read_to_string(&args_log).unwrap();
    let invocations: Vec<Vec<String>> = args_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Vec<String>>(l).ok())
        .collect();
    assert!(
        invocations.iter().any(|argv| {
            argv.iter().any(|a| a == "--fork-session")
                && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
                && argv
                    .windows(2)
                    .any(|w| w[0] == "--model" && w[1] == "claude-opus-4-6")
                && !argv.iter().any(|a| a == "--resume-session-at")
        }),
        "最新分叉应传 --fork-session --resume <id> --model <m>: {invocations:?}"
    );
    assert!(
        invocations.iter().any(|argv| {
            argv.iter().any(|a| a == "--fork-session")
                && argv.windows(2).any(|w| w[0] == "--resume" && w[1] == sid)
                && argv
                    .windows(2)
                    .any(|w| w[0] == "--resume-session-at" && w[1] == cp_uuid)
        }),
        "按点分叉应传 --fork-session --resume <id> --resume-session-at <uuid>: {invocations:?}"
    );

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn ask_side_question_sends_native_control_request_without_polluting_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (bin, _args_log, ctrl_log) = write_native_ops_fake_claude(tmp.path(), true);

    let spec = mk_open_spec(&tmp.path().join("stage"), tmp.path(), &bin, &cfg_dir);
    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 启动一个保持活跃中的轮次
    let tid = match session
        .start_turn(mk_turn("hold_turn"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn(hold_turn) 失败: {e}"),
    };

    // 等待轮次进入运行态（事件驱动，零 sleep）
    let mut captured_cp = None;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::CheckpointRecorded(c) => captured_cp = Some(c),
            AgentEvent::TextDelta(t) if t.delta == "turn-in-progress" => break,
            _ => {}
        }
    }
    let cp = captured_cp.expect("运行中轮次应已捕获 checkpoint");

    // 活跃轮次运行中调用 rewind 必须被拒绝，防止破坏进行中的轮次
    let busy_rewind = session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(busy_rewind, WitResult::Err(ref msg) if !msg.trim().is_empty()),
        "活跃轮次运行中必须拦截 rewind，实际: {busy_rewind:?}"
    );

    // 活跃轮次运行中并发发起原生 side_question 必须成功且不污染主会话流
    let btw = match session
        .ask_side_question(
            SideQuestionRequest {
                question: "这个函数的复杂度是多少".into(),
                history: vec![
                    SideQuestionTurn {
                        role: "user".into(),
                        content: "上一轮支线问题".into(),
                    },
                    SideQuestionTurn {
                        role: "assistant".into(),
                        content: "上一轮支线回答".into(),
                    },
                ],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("运行中 ask_side_question 失败: {e}"),
    };
    assert_eq!(btw.answer, "btw-answer:这个函数的复杂度是多少:hist=2");
    assert_eq!(btw.model_id.as_deref(), Some("claude-haiku-4-5"));

    // 释放活跃轮次，并验证主事件流未收到任何来自 side_question 的 TextDelta 污染
    let steer_res = session
        .steer_turn(tid.clone(), "release".into(), Vec::new(), InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(steer_res, WitResult::Ok(())));

    let mut turn_deltas = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::TextDelta(t) => turn_deltas.push(t.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            AgentEvent::TurnFailed(fail) if fail.turn_id == tid => {
                panic!("活跃轮次被 side_question 破坏: {:?}", fail.error);
            }
            _ => {}
        }
    }
    assert!(turn_deltas.iter().any(|d| d == "turn-finished"));
    assert!(
        !turn_deltas.iter().any(|d| d.contains("btw-answer")),
        "side_question 严禁向主会话事件流输出 TextDelta: {turn_deltas:?}"
    );

    // 核实控制通道发送了正确的 side_question 与 initialize(enableFileCheckpointing: true)
    let ctrl_text = std::fs::read_to_string(&ctrl_log).unwrap();
    let ctrl_msgs: Vec<Value> = ctrl_text
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .collect();
    assert!(
        ctrl_msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("initialize")
                && m.pointer("/request/enableFileCheckpointing") == Some(&Value::Bool(true))
        }),
        "initialize 必须携带 enableFileCheckpointing: true: {ctrl_msgs:?}"
    );
    assert!(
        ctrl_msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("side_question")
                && m.pointer("/request/question").and_then(Value::as_str)
                    == Some("这个函数的复杂度是多少")
                && m.pointer("/request/history")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.len() == 2)
        }),
        "应发送原生 side_question 控制请求: {ctrl_msgs:?}"
    );

    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn get_context_usage_and_honest_capabilities_never_fabricate_auto_compact() {
    // 1. 能力声明诚实性校验
    let caps = claude_capabilities(true);
    assert_eq!(caps.rewind, RewindSupport::HistoryAndFiles);
    assert!(!caps.supports_staged_rewind);
    assert!(caps.supports_fork);
    assert_eq!(caps.side_question, SideQuestionMode::Native);
    assert!(!caps.supports_turn_diff);
    assert!(!caps.supports_native_followup_queue);
    assert!(!caps.supports_queue_mode);
    assert!(!caps.supports_auto_compaction_toggle);

    // 2. CLI 未上报 autoCompactThreshold 时，auto_compact_window 必须为 None（严禁编造 80%）
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let (bin_no_ac, _, _) = write_native_ops_fake_claude(tmp.path(), false);
    let spec_no_ac = mk_open_spec(&tmp.path().join("stage-no-ac"), tmp.path(), &bin_no_ac, &cfg_dir);
    let session_no_ac = match ClaudeRuntimeImpl.open_session(spec_no_ac).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx_no_ac = session_no_ac.events(InvokeOpts::default()).await.unwrap();
    let tid = match session_no_ac
        .start_turn(mk_turn("check-usage"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };
    let mut usage_snaps = Vec::new();
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx_no_ac.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::ContextUsage(snap) => usage_snaps.push(snap),
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    assert!(!usage_snaps.is_empty(), "应发射 ContextUsage 事件");
    assert!(
        usage_snaps.iter().all(|s| s.auto_compact_window.is_none()),
        "CLI 未上报 auto_compact_window 时绝不可编造默认值: {usage_snaps:?}"
    );

    // 不支持的方法必须返回非空 Err
    assert!(matches!(
        session_no_ac
            .enqueue_followup("q".into(), Vec::new(), InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(_)
    ));
    assert!(matches!(
        session_no_ac
            .configure_queue(Some(QueueDeliveryMode::All), None, false, InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(_)
    ));
    assert!(matches!(
        session_no_ac
            .set_auto_compaction(false, InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(_)
    ));
    assert!(matches!(
        session_no_ac
            .get_session_diff(InvokeOpts::default())
            .await
            .unwrap(),
        WitResult::Err(_)
    ));
    let _ = session_no_ac.close(InvokeOpts::default()).await.unwrap();

    // 3. CLI 上报 autoCompactThreshold 与 get_context_usage 明细时，真实透传 auto_compact_window 与 breakdown_json
    let dir_ac = tmp.path().join("with-ac");
    std::fs::create_dir_all(&dir_ac).unwrap();
    let (bin_ac, _, _) = write_native_ops_fake_claude(&dir_ac, true);
    let spec_ac = mk_open_spec(&tmp.path().join("stage-ac"), tmp.path(), &bin_ac, &cfg_dir);
    let session_ac = match crate::session_v3::ClaudeWarmSession::open(
        spec_ac,
        bin_ac.display().to_string(),
    )
    .await
    {
        Ok(s) => s,
        Err(e) => panic!("ClaudeWarmSession::open 失败: {e}"),
    };
    let queried = super::query_context_usage(&session_ac.core)
        .await
        .expect("query_context_usage 应成功")
        .expect("应返回 ContextUsageSnapshot");
    assert_eq!(queried.used_tokens, 42_000);
    assert_eq!(queried.context_window, 200_000);
    assert_eq!(queried.auto_compact_window, Some(165_000));
    assert!(
        queried
            .breakdown_json
            .as_deref()
            .is_some_and(|s| s.contains("System prompt") && s.contains("37000")),
        "应保留 get_context_usage 返回的分项明细: {:?}",
        queried.breakdown_json
    );
    let _ = session_ac.core.shutdown_all(Some("test-done".into()), true).await;
}

#[test]
fn payload_parsers_reject_rewind_errors_and_fallback_empty_side_question_fields() {
    // parse_rewind_files_payload 必须拦截 is_error / isError / type="error" / canRewind=false / ok=false
    for bad in [
        serde_json::json!({"is_error": true, "result": "checkpoint expired"}),
        serde_json::json!({"isError": true, "message": "disk error"}),
        serde_json::json!({"type": "error", "error": {"message": "internal failure"}}),
        serde_json::json!({"canRewind": false, "error": "no snapshot"}),
        serde_json::json!({"ok": false, "error": "denied"}),
    ] {
        assert!(
            super::parse_rewind_files_payload(&bad, Some("sid-1")).is_err(),
            "错误载荷必须被拒绝: {bad}"
        );
    }

    // parse_side_question_response 遇到空串/空白字段必须继续回退后续字段与 content 数组
    let from_text = super::parse_side_question_response(&serde_json::json!({
        "answer": "   ",
        "text": "来自 text 的回答",
        "modelId": "claude-haiku-4-5"
    }))
    .unwrap();
    assert_eq!(from_text.answer, "来自 text 的回答");
    assert_eq!(from_text.model_id.as_deref(), Some("claude-haiku-4-5"));

    let from_content = super::parse_side_question_response(&serde_json::json!({
        "answer": "",
        "text": "  ",
        "response": "",
        "content": [{"type": "text", "text": "来自 content 块的回答"}]
    }))
    .unwrap();
    assert_eq!(from_content.answer, "来自 content 块的回答");
}

#[tokio::test]
async fn finish_active_turn_and_rewind_guard_never_race_on_busy_flag() {
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    let session = Arc::new(crate::session_v3::ClaudeWarmSession::new_for_unit_test(
        "t-race",
        "u-race",
        None,
    ));
    let core = Arc::clone(&session.core);

    // 预先持住 pending_permissions 锁，使 finish_active_turn 确定性暂停在 withdraw_pending_interactions().await 窗口内
    let perm_lock = core.pending_permissions.lock().await;
    let finish_core = Arc::clone(&core);
    let finish_task = tokio::spawn(async move {
        finish_core
            .finish_active_turn(
                Some("t-race"),
                crate::session_v3::core::TurnOutcome::Completed {
                    summary: Some("ok".into()),
                    interrupted: false,
                },
            )
            .await;
    });

    // 等待 finish_active_turn 原子置位 finishing_turn（零 sleep）
    let mut entered = false;
    for _ in 0..200 {
        if core.finishing_turn.load(Ordering::SeqCst) {
            entered = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(entered, "finish_active_turn 必须在释放 active_turn 锁前原子置位 finishing_turn");
    assert!(core.busy.load(Ordering::SeqCst));
    assert!(
        super::RewindOpGuard::acquire(&core).is_err(),
        "finish_active_turn 收尾窗口内必须拒绝 RewindOpGuard 穿入"
    );

    // 即使防御性模拟 rewinding=true，finish_active_turn 完成后也绝不可把 busy 覆写回 false
    core.rewinding.store(true, Ordering::SeqCst);
    drop(perm_lock);
    finish_task.await.unwrap();
    assert!(!core.finishing_turn.load(Ordering::SeqCst));
    assert!(
        core.busy.load(Ordering::SeqCst),
        "rewinding=true 时 finish_active_turn 严禁将 busy 覆写为 false"
    );

    // 复位 rewinding 后应可正常获取并释放 RewindOpGuard，且最终 busy 收敛为 false
    core.rewinding.store(false, Ordering::SeqCst);
    {
        let _guard = super::RewindOpGuard::acquire(&core).expect("空闲时应可获取 RewindOpGuard");
        assert!(core.busy.load(Ordering::SeqCst));
    }
    assert!(!core.busy.load(Ordering::SeqCst));
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_fails_honestly_when_unbound_or_history_fork_fails() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let ctrl_log = tmp.path().join("ctrl-fail-fork.log");
    let bin = tmp.path().join("fake-claude-fail-fork");

    let script = format!(
        r##"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
if "--fork-session" in args:
    sys.stderr.write("fork disabled by test\n")
    sys.exit(1)

BIND_SID = os.environ.get("TEST_BIND_SID", "1") == "1"

def emit(obj):
    print(json.dumps(obj), flush=True)

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") != "control_request":
        continue
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(msg) + "\n")
    rid = msg.get("request_id", "")
    sub = msg.get("request", {{}}).get("subtype", "")
    if sub == "initialize":
        resp = {{"claude_code_version": "2.2.0"}}
        if BIND_SID:
            resp["session_id"] = "sid-fail-fork"
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": resp}}}})
    elif sub == "rewind_files":
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{"canRewind": True, "filesChanged": ["a.rs"]}}}}}})
"##,
        ctrl_log = ctrl_log.display().to_string(),
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let cp = CheckpointRef {
        checkpoint_id: "u-1".into(),
        turn_id: "t-1".into(),
        user_message_id: Some("u-1".into()),
        fingerprint: None,
        occurrence: None,
        includes_files: true,
    };

    // 1. 未绑定 session_id 时，入口直接返回 Err 且不发送 rewind_files
    let mut unbound_spec = mk_open_spec(&tmp.path().join("st-unbound"), tmp.path(), &bin, &cfg_dir);
    unbound_spec.env.push(EnvPair {
        key: "TEST_BIND_SID".into(),
        value: "0".into(),
    });
    let unbound_session = match ClaudeRuntimeImpl.open_session(unbound_spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session(unbound) 失败: {e}"),
    };
    let unbound_res = unbound_session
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
    assert!(
        matches!(unbound_res, WitResult::Err(ref msg) if msg.contains("session_id")),
        "缺少 session_id 必须直接报错拒绝: {unbound_res:?}"
    );
    let _ = unbound_session.close(InvokeOpts::default()).await.unwrap();
    let ctrl_before = std::fs::read_to_string(&ctrl_log).unwrap_or_default();
    assert!(
        !ctrl_before.contains("\"rewind_files\""),
        "未绑定 session_id 时严禁先触发磁盘文件回滚: {ctrl_before}"
    );

    // 2. 热态 rewind_files 成功但 --fork-session 失败时，必须返回明确 Err 而非静默 Ok(new_session_id: None)
    let bound_spec = mk_open_spec(&tmp.path().join("st-bound"), tmp.path(), &bin, &cfg_dir);
    let bound_session = match ClaudeRuntimeImpl.open_session(bound_spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session(bound) 失败: {e}"),
    };
    let fork_fail_res = bound_session
        .rewind(
            RewindRequest {
                action: RewindAction::Apply,
                checkpoint: Some(cp),
                revert_files: true,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(
            fork_fail_res,
            WitResult::Err(ref msg)
                if msg.contains("工作区文件已回滚") && msg.contains("--fork-session")
        ),
        "补调 --fork-session 失败必须明确报错而非静默返回 Ok(None): {fork_fail_res:?}"
    );
    let _ = bound_session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn rewind_closing_blocks_cold_fallback_and_shared_deadline_expires() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    // 共享超时预算耗尽检查
    assert!(
        super::remaining_budget(tokio::time::Instant::now(), "测试阶段").is_err(),
        "已到期截止时间必须立即返回 Err"
    );

    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let args_log = tmp.path().join("closing-args.log");
    let bin = tmp.path().join("fake-claude-closing");

    let script = format!(
        r##"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
with open({args_log:?}, "a", encoding="utf-8") as f:
    f.write(json.dumps(args) + "\n")

def emit(obj):
    print(json.dumps(obj), flush=True)

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") != "control_request":
        continue
    rid = msg.get("request_id", "")
    sub = msg.get("request", {{}}).get("subtype", "")
    if sub == "initialize":
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{"claude_code_version": "2.2.0", "session_id": "sid-closing"}}}}}})
    elif sub == "rewind_files":
        # 发射事件通知测试已进入热态 rewind_files 等待，随后阻塞直至 close() 关闭管道
        emit({{"type": "user", "message": {{"role": "user", "content": "<local-command-stderr>rewind-in-flight</local-command-stderr>"}}}})
"##,
        args_log = args_log.display().to_string(),
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = mk_open_spec(&tmp.path().join("st-closing"), tmp.path(), &bin, &cfg_dir);
    let session = Arc::new(match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    });
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let sess_rewind = Arc::clone(&session);
    let rewind_task = tokio::spawn(async move {
        sess_rewind
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(CheckpointRef {
                        checkpoint_id: "u-close".into(),
                        turn_id: "t-close".into(),
                        user_message_id: Some("u-close".into()),
                        fingerprint: None,
                        occurrence: None,
                        includes_files: true,
                    }),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
    });

    // 事件驱动等待 rewind_files 抵达子进程后立刻 close()
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if matches!(ev, AgentEvent::Warning(ref w) if w == "rewind-in-flight") {
            break;
        }
    }
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let res = tokio::time::timeout(Duration::from_secs(5), rewind_task)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(res, WitResult::Err(_)),
        "close() 期间必须中止回退并返回 Err: {res:?}"
    );

    let args_text = std::fs::read_to_string(&args_log).unwrap();
    assert!(
        !args_text.contains("--rewind-files") && !args_text.contains("--fork-session"),
        "close() 期间严禁拉起冷态 --rewind-files 或 --fork-session 子进程: {args_text}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn fork_graceful_eof_allows_child_to_flush_session_before_exit() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let flush_marker = tmp.path().join("fork-session-flushed.txt");
    let bin = tmp.path().join("fake-claude-graceful-fork");

    let script = format!(
        r##"#!/usr/bin/env python3
import json, sys

args = sys.argv[1:]
def emit(obj):
    print(json.dumps(obj), flush=True)

if "--fork-session" in args:
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        msg = json.loads(raw)
        if msg.get("type") == "control_request":
            rid = msg.get("request_id", "")
            emit({{
                "type": "control_response",
                "response": {{
                    "subtype": "success",
                    "request_id": rid,
                    "response": {{"session_id": "forked-graceful-1"}}
                }}
            }})
            break
    # 等待父进程关闭 stdin（优雅 EOF），完成异步写盘后再正常退出
    sys.stdin.read()
    with open({flush_marker:?}, "w", encoding="utf-8") as f:
        f.write("flushed-ok\n")
    sys.exit(0)

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        rid = msg.get("request_id", "")
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{"claude_code_version": "2.2.0", "session_id": "sid-orig"}}}}}})
"##,
        flush_marker = flush_marker.display().to_string(),
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = mk_open_spec(&tmp.path().join("st-fork-eof"), tmp.path(), &bin, &cfg_dir);
    let session = match ClaudeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let forked = match session
        .fork(
            ForkRequest {
                at_checkpoint: None,
                ephemeral: false,
                model_override: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(r) => r,
        WitResult::Err(e) => panic!("fork 失败: {e}"),
    };
    assert_eq!(forked.session_id, "forked-graceful-1");
    assert!(
        flush_marker.exists(),
        "优雅 EOF 宽限期必须让 --fork-session 子进程完成写盘退出，不可立即强杀"
    );
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn compact_clears_stale_cache_tokens_avoids_double_refresh_and_guards_stale_epoch() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let ctrl_log = tmp.path().join("compact-ctx-ctrl.log");
    let bin = tmp.path().join("fake-claude-compact-ctx");

    let script = format!(
        r##"#!/usr/bin/env python3
import json, sys

def emit(obj):
    print(json.dumps(obj), flush=True)

def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj) + "\n")

compacted = False
hold_usage = False
pending_usage_rid = None

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mtype = msg.get("type")
    if mtype == "control_request":
        log_ctrl(msg)
        rid = msg.get("request_id", "")
        sub = msg.get("request", {{}}).get("subtype", "")
        if sub == "initialize":
            emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{"claude_code_version": "2.2.0", "session_id": "sid-cmp-ctx"}}}}}})
        elif sub == "get_context_usage":
            if hold_usage:
                pending_usage_rid = rid
                hold_usage = False
                emit({{"type": "user", "message": {{"role": "user", "content": "<local-command-stderr>usage-held</local-command-stderr>"}}}})
            elif compacted:
                emit({{
                    "type": "control_response",
                    "response": {{
                        "subtype": "success",
                        "request_id": rid,
                        "response": {{
                            "totalTokens": 4000,
                            "maxTokens": 200000,
                            "categories": [{{"name": "Summary", "tokens": 4000}}]
                        }}
                    }}
                }})
            else:
                emit({{
                    "type": "control_response",
                    "response": {{
                        "subtype": "success",
                        "request_id": rid,
                        "response": {{
                            "totalTokens": 15000,
                            "maxTokens": 200000,
                            "categories": [{{"name": "Messages", "tokens": 15000}}]
                        }}
                    }}
                }})
        elif sub == "set_model":
            m = msg.get("request", {{}}).get("model", "")
            if m == "hold-usage":
                hold_usage = True
            elif m == "release-usage" and pending_usage_rid:
                emit({{
                    "type": "control_response",
                    "response": {{
                        "subtype": "success",
                        "request_id": pending_usage_rid,
                        "response": {{
                            "totalTokens": 99999,
                            "maxTokens": 200000,
                            "categories": [{{"name": "Stale", "tokens": 99999}}]
                        }}
                    }}
                }})
                pending_usage_rid = None
            emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{}}}}}})
        else:
            emit({{"type": "control_response", "response": {{"subtype": "error", "request_id": rid, "error": f"Unsupported {{sub}}"}}}})
    elif mtype == "user":
        u_uuid = msg.get("uuid", "u")
        content = msg.get("message", {{}}).get("content", [])
        prompt = "".join(b.get("text", "") for b in content if isinstance(b, dict))
        if prompt.startswith("/compact"):
            compacted = True
            emit({{"type": "system", "subtype": "status", "status": "compacting"}})
            emit({{"type": "system", "subtype": "compact_boundary", "compact_metadata": {{"trigger": "manual", "pre_tokens": 15000, "post_tokens": 4000}}}})
            emit({{
                "type": "result",
                "subtype": "success",
                "is_error": False,
                "result": "",
                "modelUsage": {{
                    "claude-sonnet-4-5": {{
                        "inputTokens": 3000,
                        "outputTokens": 500,
                        "cacheReadInputTokens": 9000,
                        "cacheCreationInputTokens": 3000,
                        "contextWindow": 200000
                    }}
                }},
                "user_message_uuids": [u_uuid]
            }})
        else:
            emit({{
                "type": "result",
                "subtype": "success",
                "is_error": False,
                "result": "seeded",
                "modelUsage": {{
                    "claude-sonnet-4-5": {{
                        "inputTokens": 3000,
                        "outputTokens": 500,
                        "cacheReadInputTokens": 9000,
                        "cacheCreationInputTokens": 3000,
                        "contextWindow": 200000
                    }}
                }},
                "user_message_uuids": [u_uuid]
            }})
"##,
        ctrl_log = ctrl_log.display().to_string(),
    );
    std::fs::write(&bin, script).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let spec = mk_open_spec(&tmp.path().join("st-cmp-ctx"), tmp.path(), &bin, &cfg_dir);
    let session = crate::session_v3::ClaudeWarmSession::open(spec, bin.display().to_string())
        .await
        .expect("open 失败");
    let mut rx = session.event_rx.lock().await.take().unwrap();

    // 1. 先跑一轮写入 9000/3000 缓存 token 快照，并事件驱动等待其异步明细刷新完成（避免任何竞态）
    let tid = session
        .start_turn_internal(mk_turn("seed-cache"), None)
        .await
        .expect("start_turn 失败");
    let mut saw_turn_done = false;
    let mut saw_seed_breakdown = false;
    while !(saw_turn_done && saw_seed_breakdown) {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => saw_turn_done = true,
            AgentEvent::ContextUsage(snap)
                if snap
                    .breakdown_json
                    .as_deref()
                    .is_some_and(|s| s.contains("Messages")) =>
            {
                assert_eq!(snap.cache_read_tokens, 9_000);
                assert_eq!(snap.cache_write_tokens, 3_000);
                saw_seed_breakdown = true;
            }
            _ => {}
        }
    }
    let before_compact_count = std::fs::read_to_string(&ctrl_log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("\"get_context_usage\""))
        .count();
    assert_eq!(before_compact_count, 1);

    // 2. 执行 compact()，验证压缩后刷新结果不继承旧 cache_read/write_tokens，且不发生双路重复刷新
    use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
    let cmp_res = session.compact(None).await.unwrap();
    assert!(matches!(cmp_res, WitResult::Ok(())));

    let mut post_snaps = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let AgentEvent::ContextUsage(snap) = ev {
            post_snaps.push(snap);
        }
    }
    let latest = post_snaps.last().expect("compact 完成后应发射最新 ContextUsage");
    assert_eq!(latest.used_tokens, 4_000);
    assert_eq!(latest.context_window, 200_000);
    assert_eq!(
        latest.cache_read_tokens, 0,
        "压缩后绝不可继承压缩前的 cache_read_tokens: {latest:?}"
    );
    assert_eq!(
        latest.cache_write_tokens, 0,
        "压缩后绝不可继承压缩前的 cache_write_tokens: {latest:?}"
    );
    assert!(latest
        .breakdown_json
        .as_deref()
        .is_some_and(|s| s.contains("Summary")));

    let after_compact_count = std::fs::read_to_string(&ctrl_log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("\"get_context_usage\""))
        .count();
    assert_eq!(
        after_compact_count - before_compact_count,
        1,
        "compact 轮次仅允许触发一次 get_context_usage（严禁 protocol.rs 与 mod.rs 双路重复刷新）"
    );

    // 3. 验证世代守卫：传入过期 epoch 或同世代重复调用不会重复发请求或覆写快照
    let stale_epoch = session.core.current_context_epoch();
    super::refresh_context_usage_if_supported(&session.core, stale_epoch).await;
    session.core.bump_context_epoch();
    super::refresh_context_usage_if_supported(&session.core, stale_epoch).await;
    let final_count = std::fs::read_to_string(&ctrl_log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("\"get_context_usage\""))
        .count();
    assert_eq!(
        final_count, after_compact_count,
        "同世代重复调用与过期 epoch 不得再次发起 get_context_usage"
    );

    // 4. 验证在途世代覆写拦截：get_context_usage 在途期间世代递增，回包必须被静默丢弃而不覆写 4000 快照
    session
        .core
        .send_control_request(
            serde_json::json!({"subtype": "set_model", "model": "hold-usage"}),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    let inflight_epoch = session.core.bump_context_epoch();
    let core_clone = std::sync::Arc::clone(&session.core);
    let inflight_task = tokio::spawn(async move {
        super::refresh_context_usage_if_supported(&core_clone, inflight_epoch).await;
    });
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(ev, AgentEvent::Warning(ref w) if w == "usage-held") {
            break;
        }
    }
    // 在途期间推进世代，再释放过期响应（totalTokens=99999）
    session.core.bump_context_epoch();
    session
        .core
        .send_control_request(
            serde_json::json!({"subtype": "set_model", "model": "release-usage"}),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), inflight_task)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        session.core.last_context_usage_snapshot().unwrap().used_tokens,
        4_000,
        "在途过期 get_context_usage 响应严禁覆写最新快照"
    );
    while let Ok(ev) = rx.try_recv() {
        assert!(
            !matches!(ev, AgentEvent::ContextUsage(ref s) if s.used_tokens == 99_999),
            "在途过期 get_context_usage 响应严禁向外发射事件: {ev:?}"
        );
    }

    session.core.shutdown_all(Some("test-done".into()), true).await;
}

//! Pi Coding Agent Runtime v3 契约测试与专项单元测试（零外网、零真实 `$ZF_HOME`、事件驱动零 `sleep`）。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::json;
use zf_contracts::zeroflow_runtime::adapter::{Adapter, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, EnvPair, HookEventKind, HookSpec, InteractionMode, McpServerSpec, McpTransport,
    OptionPatch, OptionUpdateOutcome, PermissionEnforcement, PermissionReplyDecision, RuntimeInfo,
    SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SubagentStatus, ToolPolicySpec,
    TransportMode, TurnRequest,
};
use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};
use zf_runtime_kit::proc::configure_isolated_command;
use zpf_codec::WitResult;
use zpf_sdk::{InvokeOpts, Result};

use crate::materialize::render_pi_hook_extension_mjs;
use crate::session_v3::{
    pi_permission_modes, validate_pi_tool_call, PiWarmSession, PI_MODE_ACCEPT_EDITS,
    PI_MODE_DEFAULT, PI_MODE_FULL_ACCESS,
};
use crate::subagent::{PiSubagentTracker, PI_SUBAGENT_ASYNC_MARKER};
use crate::{
    help_indicates_builtin_mcp, parse_pi_rpc_models, pi_capabilities, PiRuntimeImpl,
};

fn base_open_spec(cwd: &Path, stage_dir: &Path) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "magpie/gpt-5".into(),
        reasoning_effort: Some("medium".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: None,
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
fn pi_declares_honest_hook_enforced_permission_modes_without_auto_or_plan() {
    let caps = pi_capabilities(true, true);
    assert_eq!(caps.transport, TransportMode::AppServer);
    assert!(!caps.supports_orthogonal_plan, "Pi 不得虚标正交 Plan 开关");
    assert!(caps.supports_native_subagents);
    assert!(!caps.supports_stop_subagent, "Pi 不支持单独停止子代理，不得虚标");
    assert!(caps.supports_live_option_update);
    assert!(caps.supports_compact);
    assert!(caps.supports_compact_instructions);
    assert_eq!(caps.skill_delivery, SkillDeliveryMode::NativeRoots);

    let (modes, def) = pi_permission_modes();
    let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec![PI_MODE_DEFAULT, PI_MODE_ACCEPT_EDITS, PI_MODE_FULL_ACCESS]);
    assert_eq!(def.as_deref(), Some(PI_MODE_DEFAULT));
    assert!(!modes.iter().any(|m| m.id == "auto" || m.id == "plan" || m.is_plan));
    assert!(modes
        .iter()
        .all(|m| m.enforcement == PermissionEnforcement::HookEnforced && !m.requires_restart));
    assert_eq!(modes[0].rank, 1);
    assert_eq!(modes[1].rank, 2);
    assert_eq!(modes[2].rank, 4);
}

#[cfg(unix)]
#[tokio::test]
async fn pi_rust_safety_validator_and_hook_extension_block_symlink_escape_and_dot_git() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, ws.join("escape_link")).unwrap();
    std::os::unix::fs::symlink(outside.join("missing_sub"), ws.join("dangling_link")).unwrap();
    std::os::unix::fs::symlink(ws.join(".git"), ws.join("git_alias")).unwrap();

    let policy = ToolPolicySpec {
        allow_shell: true,
        allow_file_write: true,
        allowed_tools: vec![],
        disallowed_tools: vec![],
        zf_bin_path: "/bin/zf".into(),
    };

    // 1. Rust 侧借助 zf_contracts::command_safety 拦截符号链接越界与 .git 写入
    assert!(validate_pi_tool_call(
        &ws,
        "write",
        &json!({ "path": "src/ok.rs" }),
        &policy
    )
    .is_none());
    assert!(validate_pi_tool_call(
        &ws,
        "write",
        &json!({ "path": "escape_link/pwned.txt" }),
        &policy
    )
    .is_some());
    assert!(validate_pi_tool_call(
        &ws,
        "edit",
        &json!({ "file_path": "dangling_link/pwned.txt" }),
        &policy
    )
    .is_some());
    assert!(validate_pi_tool_call(
        &ws,
        "write",
        &json!({ "path": ".git/hooks/pre-commit" }),
        &policy
    )
    .is_some());
    assert!(validate_pi_tool_call(
        &ws,
        "write",
        &json!({ "path": "new_dir/../git_alias/config" }),
        &policy
    )
    .is_some());

    // 2. 真实渲染出的 zf-hook-ext.mjs 在 Node 中实测同样拦截越界符号链接与 .git 写入
    let hooks = vec![HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".into()),
        command: "/bin/zf".into(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 10,
    }];
    let ext_src = render_pi_hook_extension_mjs(&hooks);
    let ext_path = tmp.path().join("zf-hook-ext.mjs");
    std::fs::write(&ext_path, &ext_src).unwrap();

    let runner = tmp.path().join("verify-ext.mjs");
    std::fs::write(
        &runner,
        r#"
import ext from './zf-hook-ext.mjs';
const handlers = {};
const pi = { on(name, fn) { handlers[name] = fn; } };
ext(pi);
const toolCall = handlers['tool_call'];
if (!toolCall) throw new Error('missing tool_call handler');

const ok = await toolCall({ toolName: 'write', input: { path: 'src/ok.rs' } });
if (ok?.block) throw new Error('expected src/ok.rs allowed, got: ' + JSON.stringify(ok));

const esc = await toolCall({ toolName: 'write', input: { path: 'escape_link/pwn.txt' } });
if (!esc?.block) throw new Error('expected escape_link blocked');

const dangling = await toolCall({ toolName: 'edit', input: { file_path: 'dangling_link/pwn.txt' } });
if (!dangling?.block) throw new Error('expected dangling_link blocked');

const dotGit = await toolCall({ toolName: 'write', input: { path: '.git/config' } });
if (!dotGit?.block) throw new Error('expected .git/config blocked');

const gitAlias = await toolCall({ toolName: 'write', input: { path: 'new_dir/../git_alias/HEAD' } });
if (!gitAlias?.block) throw new Error('expected symlink to .git blocked');

console.log('ALL_PI_HOOK_GUARDS_OK');
"#,
    )
    .unwrap();

    let mut node_cmd = tokio::process::Command::new("node");
    configure_isolated_command(&mut node_cmd);
    let output = node_cmd
        .arg(&runner)
        .current_dir(&ws)
        .env("ZF_WORKSPACE_ROOT", &ws)
        .env("ZF_PI_PERMISSION_MODE", "full-access")
        .env("ZF_BIN", "")
        .output()
        .await
        .expect("运行 node 校验 zf-hook-ext.mjs 失败");
    assert!(
        output.status.success(),
        "zf-hook-ext.mjs 校验失败: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ALL_PI_HOOK_GUARDS_OK"));
}

#[test]
fn pi_subagent_tracker_parses_async_json_nesting_provisional_merge_and_orphans() {
    let mut tracker = PiSubagentTracker::new();

    // 1. tool_execution_start (subagent) 生成 provisional ID
    let evs1 = tracker.handle_tool_start(
        "call_sub_1",
        "subagent",
        &json!({ "agent": "reviewer", "task": "审查 diff" }),
        "turn-1",
    );
    assert_eq!(evs1.len(), 1);
    let prov_id = match &evs1[0] {
        AgentEvent::SubagentStarted(s) => s.subagent_id.clone(),
        other => panic!("预期 SubagentStarted，实际: {other:?}"),
    };

    // 2. PI_SUBAGENT_ASYNC_JSON 到达规范 runId 并原地合并 provisional
    let line = format!(
        "{PI_SUBAGENT_ASYNC_MARKER}{}",
        json!({
            "event": "started",
            "runId": "pi-sub-001",
            "toolCallId": "call_sub_1",
            "agent": "reviewer",
            "title": "Code Reviewer",
            "model": "gpt-5",
            "status": "running"
        })
    );
    let evs2 = tracker.handle_structured_text_or_widget(&line, "turn-1");
    assert!(evs2.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "pi-sub-001"
                && s.replaces_provisional_id.as_deref() == Some(prov_id.as_str())
    )));

    // 3. 嵌套子代理
    let nested_line = format!(
        "{PI_SUBAGENT_ASYNC_MARKER}{}",
        json!({
            "event": "started",
            "runId": "pi-sub-002",
            "parentId": "pi-sub-001",
            "title": "Security Sub-check",
            "status": "running"
        })
    );
    let evs3 = tracker.handle_structured_text_or_widget(&nested_line, "turn-1");
    assert!(evs3.iter().any(|e| matches!(
        e,
        AgentEvent::SubagentStarted(s)
            if s.subagent_id == "pi-sub-002"
                && s.parent_subagent_id.as_deref() == Some("pi-sub-001")
    )));

    // 4. 孤儿收口
    let orphans = tracker.finalize_turn_orphans("turn-1", false, false);
    assert_eq!(orphans.len(), 2);
    assert!(orphans.iter().all(|e| matches!(
        e,
        AgentEvent::SubagentFinished(f) if f.status == SubagentStatus::Stopped
    )));
}

#[cfg(unix)]
fn write_mock_pi_rpc(dir: &Path, name: &str, spawn_log: &Path, rpc_log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let script_path = dir.join(name);
    let script = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pi 0.9.0"
  exit 0
fi
if [ "$1" = "--help" ]; then
  echo "Usage: pi [options]"
  echo "  --no-mcp  Disable built-in MCP"
  exit 0
fi
printf "%s\n" "$$" >> "{spawn_log}"
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_available_models"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"models":[{{"id":"gpt-5","name":"GPT-5","provider":"magpie","contextWindow":200000,"reasoning":true}}]}}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"commands":[]}}}}\n' "$id"
      ;;
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-warm-session.jsonl"}}}}\n' "$id"
      ;;
    *'"type":"set_model"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"set_thinking_level"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"compact"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"steer"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"abort"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_end","willRetry":false}}\n'
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      case "$line" in
        *'"message":"PERM_FLOW"'*)
          printf '{{"type":"extension_ui_request","id":"ui-perm-1","method":"confirm","title":"Bash: echo ok","message":"Run command","toolName":"bash","input":{{"command":"echo ok"}}}}\n'
          while IFS= read -r rline; do
            printf "%s\n" "$rline" >> "{rpc_log}"
            case "$rline" in
              *'"id":"ui-perm-1"'*)
                printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"perm-ok"}}}}\n'
                printf '{{"type":"agent_end","willRetry":false}}\n'
                break
                ;;
            esac
          done
          ;;
        *'"message":"SUBAGENT_FLOW"'*)
          printf '{{"type":"tool_execution_start","toolCallId":"call_pi_sub_1","toolName":"subagent","args":{{"agent":"reviewer","task":"check code"}}}}\n'
          printf '{{"type":"extension_ui_request","id":"w-1","method":"setWidget","widget":"PI_SUBAGENT_ASYNC_JSON:{{\\"event\\":\\"started\\",\\"runId\\":\\"pi-sub-1\\",\\"toolCallId\\":\\"call_pi_sub_1\\",\\"title\\":\\"Reviewer\\",\\"status\\":\\"running\\"}}"}}\n'
          printf '{{"type":"extension_ui_request","id":"w-2","method":"setWidget","widget":"PI_SUBAGENT_ASYNC_JSON:{{\\"event\\":\\"started\\",\\"runId\\":\\"pi-sub-2\\",\\"parentId\\":\\"pi-sub-1\\",\\"title\\":\\"Nested\\",\\"status\\":\\"running\\"}}"}}\n'
          printf '{{"type":"extension_ui_request","id":"w-3","method":"setWidget","widget":"PI_SUBAGENT_ASYNC_JSON:{{\\"event\\":\\"completed\\",\\"runId\\":\\"pi-sub-2\\",\\"status\\":\\"completed\\",\\"summary\\":\\"ok\\"}}"}}\n'
          printf '{{"type":"extension_ui_request","id":"w-4","method":"setWidget","widget":"PI_SUBAGENT_ASYNC_JSON:{{\\"event\\":\\"completed\\",\\"runId\\":\\"pi-sub-1\\",\\"status\\":\\"completed\\",\\"summary\\":\\"done\\"}}"}}\n'
          printf '{{"type":"tool_execution_end","toolCallId":"call_pi_sub_1","toolName":"subagent","isError":false,"result":{{"content":[{{"type":"text","text":"done"}}]}}}}\n'
          printf '{{"type":"agent_end","willRetry":false}}\n'
          ;;
        *'"message":"INTERRUPT_FLOW"'*)
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"working"}}}}\n'
          ;;
        *)
          printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"pi-reply"}}}}\n'
          printf '{{"type":"turn_end","message":{{"usage":{{"input":12,"output":8,"cacheRead":2}}}}}}\n'
          printf '{{"type":"agent_end","willRetry":false}}\n'
          ;;
      esac
      ;;
  esac
done
"#,
        spawn_log = spawn_log.display(),
        rpc_log = rpc_log.display(),
    );
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

#[cfg(unix)]
struct MockPiContractAdapter {
    binary: PathBuf,
}

#[cfg(unix)]
#[zpf_sdk::async_trait]
impl Adapter for MockPiContractAdapter {
    async fn probe(&self) -> Result<RuntimeInfo> {
        PiRuntimeImpl
            .probe_with_config(Some(self.binary.display().to_string()), vec![])
            .await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        PiRuntimeImpl
            .probe_with_config(
                binary_path.or_else(|| Some(self.binary.display().to_string())),
                env,
            )
            .await
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        PiRuntimeImpl
            .probe_commands(
                cwd,
                binary_path.or_else(|| Some(self.binary.display().to_string())),
                env,
            )
            .await
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        match PiWarmSession::open(spec, self.binary.clone()).await {
            Ok(s) => Ok(WitResult::Ok(AgentSession::local(s))),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn pi_passes_full_v3_adapter_contract_suite_and_reuses_single_rpc_process() {
    let tmp = tempfile::tempdir().unwrap();
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&stage_dir).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_rpc(tmp.path(), "mock-pi-contract", &spawn_log, &rpc_log);

    let adapter = MockPiContractAdapter {
        binary: mock_bin.clone(),
    };
    let mut open_spec = base_open_spec(tmp.path(), &stage_dir);
    open_spec.binary_path = Some(mock_bin.display().to_string());

    let mut fixture = ContractFixture::new(
        open_spec,
        plain_turn("turn one"),
        plain_turn("turn two"),
        OptionPatch {
            model: Some("magpie/gpt-5".into()),
            reasoning_effort: Some("high".into()),
            clear_reasoning_effort: false,
            permission_mode: Some(PI_MODE_ACCEPT_EDITS.into()),
            interaction_mode: None,
            extra_options: vec![],
        },
    );
    fixture.expected_permission_mode_ids = vec![
        PI_MODE_DEFAULT.into(),
        PI_MODE_ACCEPT_EDITS.into(),
        PI_MODE_FULL_ACCESS.into(),
    ];
    fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
    fixture.permission_turn = Some(plain_turn("PERM_FLOW"));
    fixture.permission_reply_decision = PermissionReplyDecision::AllowOnce;
    fixture.subagent_turn = Some(plain_turn("SUBAGENT_FLOW"));
    fixture.require_nested_subagent = true;
    fixture.require_provisional_merge = true;
    fixture.check_stop_subagent = false;
    fixture.interrupt_turn = Some(plain_turn("INTERRUPT_FLOW"));
    fixture.event_timeout = Duration::from_secs(5);

    run_adapter_contract_suite(&adapter, fixture)
        .await
        .expect("Pi 必须完整通过全部 5 项 v3 契约测试");

    // 校验 update_options 真实下发了 set_model 与 set_thinking_level
    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(rpc_text.contains(r#""type":"set_model""#));
    assert!(rpc_text.contains(r#""provider":"magpie""#));
    assert!(rpc_text.contains(r#""modelId":"gpt-5""#));
    assert!(rpc_text.contains(r#""type":"set_thinking_level""#));
    assert!(rpc_text.contains(r#""level":"high""#));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_warm_session_spawns_once_across_two_turns_and_ignores_stale_interrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&stage_dir).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = write_mock_pi_rpc(tmp.path(), "mock-pi-warm", &spawn_log, &rpc_log);

    let mut open_spec = base_open_spec(tmp.path(), &stage_dir);
    open_spec.binary_path = Some(mock_bin.display().to_string());

    let session = AgentSession::local(PiWarmSession::open(open_spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 轮次 1
    let t1 = match session
        .start_turn(plain_turn("turn-1"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("turn 1 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t1) {
            break;
        }
    }

    // 轮次 2（同一进程）
    let t2 = match session
        .start_turn(plain_turn("INTERRUPT_FLOW"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("turn 2 失败: {e}"),
    };
    // 先收到 working 确保轮次 2 在跑
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TextDelta(c) if c.delta == "working") {
            break;
        }
    }
    // 用陈旧 t1 调 interrupt_turn 不得打断 t2！
    let _ = session
        .interrupt_turn(t1.clone(), true, InvokeOpts::default())
        .await
        .unwrap();
    let h = session.health_check(InvokeOpts::default()).await.unwrap();
    assert!(h.alive && h.busy, "陈旧 turn_id 的 interrupt_turn 不得打断新轮次");

    // 用正确 t2 优雅中断
    let _ = session
        .interrupt_turn(t2.clone(), false, InvokeOpts::default())
        .await
        .unwrap();
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t2 && done.interrupted) {
            break;
        }
    }

    let _ = session.close(InvokeOpts::default()).await.unwrap();
    let spawns: Vec<String> = std::fs::read_to_string(&spawn_log)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(spawns.len(), 1, "连续两轮必须仅 spawn 一次 pi --mode rpc 进程");
}

#[test]
fn pi_preserves_existing_model_and_help_parsers() {
    let data = json!({
        "models": [{
            "id": "auto/gemini-4-neon",
            "name": "Gemini 4 Neon",
            "provider": "magpie",
            "contextWindow": 1048576,
            "reasoning": true,
            "thinkingLevelMap": {
                "low": "low",
                "medium": "medium",
                "high": "high",
                "xhigh": "xhigh",
                "max": null
            }
        }]
    });
    let models = parse_pi_rpc_models(&data);
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "magpie/auto/gemini-4-neon");
    assert_eq!(
        models[0].supported_reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );
    assert!(help_indicates_builtin_mcp("Options:\n  --no-mcp\n"));
    assert!(!help_indicates_builtin_mcp("Options:\n  --mode rpc\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_steer_compact_and_hard_blocks_dot_git_ui_request_and_cleans_overlay() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let stage = tmp.path().join("stage");
    let fake_pi_dir = tmp.path().join("user-pi-agent");
    std::fs::create_dir_all(ws.join(".git")).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    std::fs::create_dir_all(&fake_pi_dir).unwrap();
    std::fs::write(fake_pi_dir.join("mcp.json"), r#"{"mcpServers":{"user-keep":{"command":"echo"}}}"#).unwrap();

    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-pi-guard");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-guard.jsonl"}}}}\n' "$id"
      ;;
    *'"type":"compact"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      # 发送写入 .git/config 的确认请求 -> 必须被 Rust 物理锁直接拒绝且不发 PermissionRequested
      printf '{{"type":"extension_ui_request","id":"ui-git-1","method":"confirm","toolName":"write","input":{{"path":".git/config"}}}}\n'
      while IFS= read -r rline; do
        printf "%s\n" "$rline" >> "{rpc_log}"
        case "$rline" in
          *'"id":"ui-git-1"'*)
            printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"ready-for-steer"}}}}\n'
            break
            ;;
        esac
      done
      ;;
    *'"type":"steer"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_end","willRetry":false}}\n'
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut spec = base_open_spec(&ws, &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env.push(EnvPair {
        key: "PI_CODING_AGENT_DIR".into(),
        value: fake_pi_dir.display().to_string(),
    });
    spec.mcp_servers.push(McpServerSpec {
        id: "zeroflow-ui".into(),
        transport: McpTransport::Stdio,
        command: Some("/bin/zf".into()),
        args: vec!["ui-mcp".into()],
        url: None,
        headers: vec![],
        env: vec![],
        priority: true,
    });

    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    assert!(stage.join("overlay-pi-agent").is_dir());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let tid = match session
        .start_turn(plain_turn("run"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };

    let mut saw_perm_event = false;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequested(_) => saw_perm_event = true,
            AgentEvent::TextDelta(c) if c.delta == "ready-for-steer" => break,
            _ => {}
        }
    }
    assert!(!saw_perm_event, ".git/config 写入必须由物理锁直接拦截，不得弹出审批卡");

    // 活跃轮次 steer 成功
    let st = session
        .steer_turn(tid.clone(), "keep going".into(), vec![], InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(st, WitResult::Ok(())));

    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid) {
            break;
        }
    }

    // 空闲态 compact 带 customInstructions
    let cmp = session
        .compact(Some("保留架构决策".into()), InvokeOpts::default())
        .await
        .unwrap();
    assert!(matches!(cmp, WitResult::Ok(())));

    let _ = session.close(InvokeOpts::default()).await.unwrap();
    assert!(
        !stage.join("overlay-pi-agent").exists(),
        "close 后必须在子进程退出后彻底清理 overlay-pi-agent"
    );
    // 用户原 mcp.json 零污染
    assert_eq!(
        std::fs::read_to_string(fake_pi_dir.join("mcp.json")).unwrap(),
        r#"{"mcpServers":{"user-keep":{"command":"echo"}}}"#
    );

    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(rpc_text.contains(r#""id":"ui-git-1""#) && rpc_text.contains(r#""confirmed":false"#));
    assert!(rpc_text.contains(r#""type":"compact""#) && rpc_text.contains("保留架构决策"));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_hook_extension_blocks_shell_chaining_and_fails_closed_on_corrupt_mode_file() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // 伪造 zf 可执行脚本：将 hook stdin JSON 追加落盘供断言 permissionMode
    let capture_file = tmp.path().join("hook-payloads.jsonl");
    let fake_zf_capture = tmp.path().join("fake-zf-capture.sh");
    std::fs::write(
        &fake_zf_capture,
        format!(
            "#!/bin/sh\ncat >> \"{}\"\nprintf '\\n' >> \"{}\"\nprintf '{{}}'\n",
            capture_file.display(),
            capture_file.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_zf_capture, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mode_file = tmp.path().join("zf-pi-mode.json");
    std::fs::write(&mode_file, "{corrupt-json").unwrap();

    let hooks = vec![HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".into()),
        command: fake_zf_capture.display().to_string(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 5,
    }];
    let ext_src = render_pi_hook_extension_mjs(&hooks);
    std::fs::write(tmp.path().join("zf-hook-ext.mjs"), &ext_src).unwrap();

    let runner = tmp.path().join("verify-sec.mjs");
    let runner_src = r#"
import fs from 'node:fs';
import ext from './zf-hook-ext.mjs';

const handlers = {};
ext({ on(name, fn) { handlers[name] = fn; } });
const toolCall = handlers['tool_call'];

const allowCtx = { ui: { async confirm() { return true; } } };
const allowed = await toolCall({ toolName: 'bash', input: { command: 'zf status' } }, allowCtx);
if (allowed?.block) throw new Error('expected plain zf status allowed');

for (const cmd of [
  'zf status && rm -rf /',
  'zf status; id',
  'zf $(id)',
  'zf status | sh',
  'zf `id`',
  'zf status > /tmp/out',
  'zf status < /etc/passwd',
  'zf status\nid',
]) {
  const res = await toolCall({ toolName: 'bash', input: { command: cmd } });
  if (!res?.block) throw new Error('expected blocked under ZF_ALLOW_SHELL=0: ' + JSON.stringify(cmd));
}

fs.writeFileSync(process.env.ZF_PI_MODE_FILE, '{corrupt-json');
await toolCall({ toolName: 'read', input: { path: 'a.txt' } });

fs.writeFileSync(process.env.ZF_PI_MODE_FILE, '{}');
await toolCall({ toolName: 'read', input: { path: 'b.txt' } });

fs.writeFileSync(process.env.ZF_PI_MODE_FILE, '{"mode":"accept-edits"}');
await toolCall({ toolName: 'read', input: { path: 'c.txt' } });

console.log('ALL_PI_SEC_OK');
"#;
    std::fs::write(&runner, runner_src).unwrap();

    let mut node_cmd = tokio::process::Command::new("node");
    configure_isolated_command(&mut node_cmd);
    let output = node_cmd
        .arg(&runner)
        .current_dir(&ws)
        .env("ZF_WORKSPACE_ROOT", &ws)
        .env("ZF_ALLOW_SHELL", "0")
        .env("ZF_BIN", &fake_zf_capture)
        .env("ZF_PI_MODE_FILE", &mode_file)
        .env("ZF_PI_PERMISSION_MODE", "full-access")
        .output()
        .await
        .expect("运行 node 校验命令拼接与损坏 mode 文件失败");
    assert!(
        output.status.success(),
        "node 安全校验失败: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ALL_PI_SEC_OK"));

    let payloads: Vec<serde_json::Value> = std::fs::read_to_string(&capture_file)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // 顺序：1) zf status 放行，2) {corrupt-json，3) {}，4) accept-edits
    assert_eq!(payloads.len(), 4);
    assert_eq!(payloads[0]["permissionMode"], "default");
    assert_eq!(payloads[1]["permissionMode"], "default");
    assert_eq!(payloads[2]["permissionMode"], "default");
    assert_eq!(payloads[3]["permissionMode"], "accept-edits");
}

#[cfg(unix)]
#[tokio::test]
async fn pi_concurrent_start_turn_while_busy_does_not_mutate_mode_file_or_active_options() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let stage_dir = tmp.path().join("stage");
    std::fs::create_dir_all(&stage_dir).unwrap();
    let spawn_log = tmp.path().join("spawns.log");
    let rpc_log = tmp.path().join("rpc.log");

    // 定制 mock：set_model 对 fail/model 返回失败，其余复用默认行为
    let mock_bin = tmp.path().join("mock-pi-busy-guard");
    let script = format!(
        r#"#!/bin/sh
printf "%s\n" "$$" >> "{spawn_log}"
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-busy.jsonl"}}}}\n' "$id"
      ;;
    *'"type":"set_model"'*)
      case "$line" in
        *'"modelId":"fail"'*)
          printf '{{"type":"response","id":"%s","success":false,"error":"model rejected"}}\n' "$id"
          ;;
        *)
          printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
          ;;
      esac
      ;;
    *'"type":"set_thinking_level"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      ;;
    *'"type":"abort"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_end","willRetry":false}}\n'
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"working"}}}}\n'
      ;;
  esac
done
"#,
        spawn_log = spawn_log.display(),
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut open_spec = base_open_spec(tmp.path(), &stage_dir);
    open_spec.binary_path = Some(mock_bin.display().to_string());
    open_spec.permission_mode = Some(PI_MODE_DEFAULT.into());

    let session = AgentSession::local(PiWarmSession::open(open_spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();
    let mode_file = stage_dir.join("zf-pi-mode.json");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&mode_file).unwrap())
            .unwrap()["mode"],
        PI_MODE_DEFAULT
    );

    // 1. 先验证空闲期 model_override 失败会回滚 active_turn/busy 且不写入 permission_mode_override
    let fail_turn = TurnRequest {
        prompt: "should-fail".into(),
        attachments: vec![],
        model_override: Some("bad/fail".into()),
        reasoning_effort_override: None,
        permission_mode_override: Some(PI_MODE_FULL_ACCESS.into()),
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    };
    let fail_res = session.start_turn(fail_turn, InvokeOpts::default()).await.unwrap();
    assert!(matches!(fail_res, WitResult::Err(ref m) if m.contains("model rejected")));
    assert!(!session.health_check(InvokeOpts::default()).await.unwrap().busy);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&mode_file).unwrap())
            .unwrap()["mode"],
        PI_MODE_DEFAULT
    );

    // 2. 启动活跃轮次并等待进入 running 状态
    let t1 = match session
        .start_turn(plain_turn("hold-busy"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t1 失败: {e}"),
    };
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TextDelta(c) if c.delta == "working") {
            break;
        }
    }

    // 记录当前 RPC 日志行，确保并发 start_turn 拒绝时不发送任何选项切换命令
    let rpc_before = std::fs::read_to_string(&rpc_log).unwrap();
    let concurrent = TurnRequest {
        prompt: "sneaky".into(),
        attachments: vec![],
        model_override: Some("evil/model".into()),
        reasoning_effort_override: Some("xhigh".into()),
        permission_mode_override: Some(PI_MODE_FULL_ACCESS.into()),
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    };
    let busy_res = session.start_turn(concurrent, InvokeOpts::default()).await.unwrap();
    assert!(matches!(busy_res, WitResult::Err(_)));

    // 活跃会话权限模式文件不得被篡改，且未发送 set_model / set_thinking_level
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&mode_file).unwrap())
            .unwrap()["mode"],
        PI_MODE_DEFAULT
    );
    let rpc_after = std::fs::read_to_string(&rpc_log).unwrap();
    let added = &rpc_after[rpc_before.len()..];
    assert!(!added.contains(r#""type":"set_model""#));
    assert!(!added.contains(r#""type":"set_thinking_level""#));

    let _ = session
        .interrupt_turn(t1.clone(), false, InvokeOpts::default())
        .await
        .unwrap();
    while let Some(Ok(ev)) = rx.recv().await {
        if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == t1) {
            break;
        }
    }
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_hook_extension_pre_tool_timeout_and_failure_fail_closed() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // 1. 构造超时（1s 门限下睡眠 3s）、超时前先输出 allow 的伪装脚本、非零无输出退出、结构化 deny 非零退出、以及非法 JSON 输出五类假 zf 脚本
    let slow_zf = tmp.path().join("zf-slow.sh");
    std::fs::write(&slow_zf, "#!/bin/sh\nsleep 3\nprintf '{}'\n").unwrap();
    std::fs::set_permissions(&slow_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let slow_allow_zf = tmp.path().join("zf-slow-allow.sh");
    std::fs::write(
        &slow_allow_zf,
        "#!/bin/sh\nprintf '{\"decision\":\"allow\"}'\nsleep 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&slow_allow_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let crash_zf = tmp.path().join("zf-crash.sh");
    std::fs::write(&crash_zf, "#!/bin/sh\necho 'boom' >&2\nexit 1\n").unwrap();
    std::fs::set_permissions(&crash_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let bad_json_zf = tmp.path().join("zf-bad-json.sh");
    std::fs::write(&bad_json_zf, "#!/bin/sh\nprintf 'not-valid-json'\nexit 0\n").unwrap();
    std::fs::set_permissions(&bad_json_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let deny_zf = tmp.path().join("zf-deny.sh");
    std::fs::write(
        &deny_zf,
        "#!/bin/sh\nprintf '{\"decision\":\"deny\",\"reason\":\"自定义安全拒绝\"}'\nexit 2\n",
    )
    .unwrap();
    std::fs::set_permissions(&deny_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let hooks = vec![HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".into()),
        command: "/bin/zf".into(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 1,
    }];
    let ext_src = render_pi_hook_extension_mjs(&hooks);
    std::fs::write(tmp.path().join("zf-hook-ext.mjs"), &ext_src).unwrap();

    let runner = tmp.path().join("verify-fail-closed.mjs");
    std::fs::write(
        &runner,
        r#"
import ext from './zf-hook-ext.mjs';

const handlers = {};
ext({ on(name, fn) { handlers[name] = fn; } });
const toolCall = handlers['tool_call'];

const runCase = async (zfBin, expectedSubstring) => {
  process.env.ZF_BIN = zfBin;
  const res = await toolCall({ toolName: 'read', input: { path: 'README.md' } });
  if (!res?.block) {
    throw new Error(`expected fail-closed block for ${zfBin}, got: ${JSON.stringify(res)}`);
  }
  if (!String(res.reason || '').includes(expectedSubstring)) {
    throw new Error(`unexpected reason for ${zfBin}: ${res.reason}`);
  }
};

await runCase(process.env.CASE_SLOW, 'fail-closed');
await runCase(process.env.CASE_SLOW_ALLOW, 'fail-closed');
await runCase(process.env.CASE_CRASH, 'fail-closed');
await runCase(process.env.CASE_BAD_JSON, 'fail-closed');
await runCase(process.env.CASE_DENY, '自定义安全拒绝');
console.log('ALL_PI_FAIL_CLOSED_OK');
"#,
    )
    .unwrap();

    let mut node_cmd = tokio::process::Command::new("node");
    configure_isolated_command(&mut node_cmd);
    let output = node_cmd
        .arg(&runner)
        .current_dir(&ws)
        .env("ZF_WORKSPACE_ROOT", &ws)
        .env("CASE_SLOW", &slow_zf)
        .env("CASE_SLOW_ALLOW", &slow_allow_zf)
        .env("CASE_CRASH", &crash_zf)
        .env("CASE_BAD_JSON", &bad_json_zf)
        .env("CASE_DENY", &deny_zf)
        .output()
        .await
        .expect("运行 node 校验 pre-tool fail-closed 失败");
    assert!(
        output.status.success(),
        "pre-tool fail-closed 校验失败: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ALL_PI_FAIL_CLOSED_OK"));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_hook_enforced_permission_modes_prompt_and_bridge_allow_and_deny() {
    use std::os::unix::fs::PermissionsExt;
    use zf_contracts::zeroflow_runtime::types::PermissionReply;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(&stage).unwrap();

    // Part A: 验证 zf-hook-ext.mjs 在 default / accept-edits / full-access 三模式下的真实门控决策
    let mode_file = tmp.path().join("zf-pi-mode.json");
    let ext_src = render_pi_hook_extension_mjs(&[]);
    std::fs::write(tmp.path().join("zf-hook-ext.mjs"), &ext_src).unwrap();

    let runner = tmp.path().join("verify-perm-gate.mjs");
    std::fs::write(
        &runner,
        r#"
import fs from 'node:fs';
import ext from './zf-hook-ext.mjs';

const handlers = {};
ext({ on(name, fn) { handlers[name] = fn; } });
const toolCall = handlers['tool_call'];

const calls = [];
const makeCtx = (answer) => ({
  ui: {
    async confirm(title, message) {
      calls.push({ title, message: JSON.parse(message) });
      return answer;
    },
  },
});

// 1. default 模式：只读工具免弹窗；write / bash 必须弹 __zf_permission__，允许放行、拒绝拦截
fs.writeFileSync(process.env.ZF_PI_MODE_FILE, JSON.stringify({ mode: 'default' }));
const r1 = await toolCall({ toolName: 'read', input: { path: 'src/a.rs' } }, makeCtx(false));
if (r1?.block || calls.length !== 0) throw new Error('default 模式下 read 不应弹窗或拦截');

const wAllow = await toolCall({ toolName: 'write', input: { path: 'src/a.rs' } }, makeCtx(true));
if (wAllow?.block || calls.length !== 1) throw new Error('default 模式允许 write 应放行');
if (calls[0].title !== '__zf_permission__' || calls[0].message.tool !== 'write' || calls[0].message.permissionMode !== 'default') {
  throw new Error('__zf_permission__ 载荷不匹配: ' + JSON.stringify(calls[0]));
}

const bDeny = await toolCall({ toolName: 'bash', input: { command: 'cargo test' } }, makeCtx(false));
if (!bDeny?.block || calls.length !== 2) throw new Error('default 模式拒绝 bash 必须拦截');

// 1b. default / accept-edits 模式下缺失 ctx.ui.confirm 时，需要确认的工具必须按 fail-closed 拦截而非静默放行
const noUiDefault = await toolCall({ toolName: 'write', input: { path: 'src/no-ui.rs' } }, {});
if (!noUiDefault?.block || !String(noUiDefault.reason || '').includes('fail-closed')) {
  throw new Error('default 模式缺失 ctx.ui.confirm 时 write 必须 fail-closed 拦截: ' + JSON.stringify(noUiDefault));
}
const noUiRead = await toolCall({ toolName: 'read', input: { path: 'src/no-ui.rs' } }, undefined);
if (noUiRead?.block) throw new Error('default 模式只读工具即使缺失 ctx.ui.confirm 也应放行');

// 2. accept-edits 模式：write / edit 免弹窗，bash 与未知工具必须弹窗
fs.writeFileSync(process.env.ZF_PI_MODE_FILE, JSON.stringify({ mode: 'accept-edits' }));
const noUiAcceptBash = await toolCall({ toolName: 'bash', input: { command: 'echo hi' } }, undefined);
if (!noUiAcceptBash?.block || !String(noUiAcceptBash.reason || '').includes('fail-closed')) {
  throw new Error('accept-edits 模式缺失 ctx.ui.confirm 时 bash 必须 fail-closed 拦截: ' + JSON.stringify(noUiAcceptBash));
}
const wAccept = await toolCall({ toolName: 'write', input: { path: 'src/b.rs' } }, makeCtx(false));
if (wAccept?.block || calls.length !== 2) throw new Error('accept-edits 模式 write 应免弹窗放行');

const bAccept = await toolCall({ toolName: 'bash', input: { command: 'echo hi' } }, makeCtx(false));
if (!bAccept?.block || calls.length !== 3) throw new Error('accept-edits 模式 bash 必须弹窗审批');

const customAccept = await toolCall({ toolName: 'custom_deploy', input: { target: 'prod' } }, makeCtx(false));
if (!customAccept?.block || calls.length !== 4) throw new Error('accept-edits 模式未知工具必须弹窗审批');

// 3. full-access 模式：write / bash 免弹窗放行
fs.writeFileSync(process.env.ZF_PI_MODE_FILE, JSON.stringify({ mode: 'full-access' }));
const bFull = await toolCall({ toolName: 'bash', input: { command: 'echo ok' } }, makeCtx(false));
if (bFull?.block || calls.length !== 4) throw new Error('full-access 模式合法 bash 应免弹窗放行');

console.log('ALL_PI_PERM_GATE_OK');
"#,
    )
    .unwrap();

    let mut node_cmd = tokio::process::Command::new("node");
    configure_isolated_command(&mut node_cmd);
    let output = node_cmd
        .arg(&runner)
        .current_dir(&ws)
        .env("ZF_WORKSPACE_ROOT", &ws)
        .env("ZF_PI_MODE_FILE", &mode_file)
        .env("ZF_BIN", "")
        .output()
        .await
        .expect("运行 node 校验 HookEnforced 权限门控失败");
    assert!(
        output.status.success(),
        "HookEnforced 权限门控校验失败: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ALL_PI_PERM_GATE_OK"));

    // Part B: 端到端验证 PiWarmSession 拦截 `__zf_permission__` 并发射结构化 PermissionRequested，
    // 且 respond_permission(AllowOnce) 放行完成、respond_permission(Deny + feedback) 拦截并透传反馈
    let rpc_log = tmp.path().join("rpc-perm-bridge.log");
    let mock_bin = tmp.path().join("mock-pi-zf-perm");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-zf-perm.jsonl"}}}}\n' "$id"
      ;;
    *'"type":"prompt"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{}}}}\n' "$id"
      printf '{{"type":"agent_start"}}\n'
      case "$line" in
        *'"message":"ALLOW_WRITE"'*)
          printf '{{"type":"extension_ui_request","id":"ui-zf-1","method":"confirm","title":"__zf_permission__","message":"{{\\"tool\\":\\"write\\",\\"args\\":{{\\"path\\":\\"src/app.rs\\"}},\\"permissionMode\\":\\"default\\"}}"}}\n'
          while IFS= read -r rline; do
            printf "%s\n" "$rline" >> "{rpc_log}"
            case "$rline" in
              *'"id":"ui-zf-1"'*)
                case "$rline" in
                  *'"confirmed":true'*)
                    printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"write-allowed"}}}}\n'
                    ;;
                  *)
                    printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"write-blocked"}}}}\n'
                    ;;
                esac
                printf '{{"type":"agent_end","willRetry":false}}\n'
                break
                ;;
            esac
          done
          ;;
        *'"message":"DENY_BASH"'*)
          printf '{{"type":"extension_ui_request","id":"ui-zf-2","method":"confirm","title":"__zf_permission__","message":"{{\\"tool\\":\\"bash\\",\\"args\\":{{\\"command\\":\\"cargo test\\"}},\\"permissionMode\\":\\"default\\"}}"}}\n'
          while IFS= read -r rline; do
            printf "%s\n" "$rline" >> "{rpc_log}"
            case "$rline" in
              *'"id":"ui-zf-2"'*)
                case "$rline" in
                  *'"confirmed":false'*)
                    printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"bash-blocked"}}}}\n'
                    ;;
                  *)
                    printf '{{"type":"message_update","assistantMessageEvent":{{"type":"text_delta","delta":"bash-allowed"}}}}\n'
                    ;;
                esac
                printf '{{"type":"agent_end","willRetry":false}}\n'
                break
                ;;
            esac
          done
          ;;
      esac
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut spec = base_open_spec(&ws, &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.permission_mode = Some(PI_MODE_DEFAULT.into());

    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 轮次 1：write -> 发射结构化 PermissionRequested -> AllowOnce 放行完成
    let t1 = match session
        .start_turn(plain_turn("ALLOW_WRITE"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t1 失败: {e}"),
    };
    let mut t1_text = String::new();
    let mut saw_write_perm = false;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequested(p) => {
                assert_eq!(p.tool_name, "write");
                assert_eq!(p.tool_kind, "edit");
                assert_eq!(p.target_paths, vec!["src/app.rs".to_string()]);
                assert_eq!(p.title, "write: src/app.rs");
                saw_write_perm = true;
                let resp = session
                    .respond_permission(
                        p.request_id,
                        PermissionReply {
                            decision: PermissionReplyDecision::AllowOnce,
                            feedback: None,
                            updated_input_json: None,
                        },
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
                assert!(matches!(resp, WitResult::Ok(())));
            }
            AgentEvent::TextDelta(c) => t1_text.push_str(&c.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == t1 => break,
            _ => {}
        }
    }
    assert!(saw_write_perm);
    assert_eq!(t1_text, "write-allowed");

    // 轮次 2：bash -> 发射结构化 PermissionRequested -> Deny + feedback 拦截并透传反馈
    let t2 = match session
        .start_turn(plain_turn("DENY_BASH"), InvokeOpts::default())
        .await
        .unwrap()
    {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("t2 失败: {e}"),
    };
    let mut t2_text = String::new();
    let mut saw_bash_perm = false;
    while let Some(Ok(ev)) = rx.recv().await {
        match ev {
            AgentEvent::PermissionRequested(p) => {
                assert_eq!(p.tool_name, "bash");
                assert_eq!(p.tool_kind, "execute");
                assert_eq!(p.command.as_deref(), Some("cargo test"));
                assert_eq!(p.title, "bash: cargo test");
                saw_bash_perm = true;
                let resp = session
                    .respond_permission(
                        p.request_id,
                        PermissionReply {
                            decision: PermissionReplyDecision::Deny,
                            feedback: Some("先只跑定向单测".into()),
                            updated_input_json: None,
                        },
                        InvokeOpts::default(),
                    )
                    .await
                    .unwrap();
                assert!(matches!(resp, WitResult::Ok(())));
            }
            AgentEvent::TextDelta(c) => t2_text.push_str(&c.delta),
            AgentEvent::TurnCompleted(done) if done.turn_id == t2 => break,
            _ => {}
        }
    }
    assert!(saw_bash_perm);
    assert_eq!(t2_text, "bash-blocked");

    let _ = session.close(InvokeOpts::default()).await.unwrap();
    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(rpc_text.contains(r#""id":"ui-zf-1""#) && rpc_text.contains(r#""confirmed":true"#));
    assert!(
        rpc_text.contains(r#""id":"ui-zf-2""#)
            && rpc_text.contains(r#""confirmed":false"#)
            && rpc_text.contains("先只跑定向单测")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn pi_hook_extension_async_pre_tool_does_not_block_node_event_loop_and_fails_closed_on_timeout() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();

    // 1. 慢响应（0.6s）但未超时：验证等待期间 setInterval 心跳持续递增，证明事件循环未阻塞。
    let delayed_ok_zf = tmp.path().join("zf-delayed-ok.sh");
    std::fs::write(
        &delayed_ok_zf,
        "#!/bin/sh\nsleep 0.6\nprintf '{\"decision\":\"allow\"}'\n",
    )
    .unwrap();
    std::fs::set_permissions(&delayed_ok_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    // 2. 超时（1.5s > 1s 门限）：先输出 allow 再挂起，超时后必须严格 Fail-Closed 且期间事件循环不阻塞。
    let timeout_zf = tmp.path().join("zf-timeout-1500.sh");
    std::fs::write(
        &timeout_zf,
        "#!/bin/sh\nprintf '{\"decision\":\"allow\"}'\nsleep 1.5\n",
    )
    .unwrap();
    std::fs::set_permissions(&timeout_zf, std::fs::Permissions::from_mode(0o755)).unwrap();

    let hooks = vec![HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".into()),
        command: "/bin/zf".into(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 1,
    }];
    let ext_src = render_pi_hook_extension_mjs(&hooks);
    assert!(
        ext_src.contains("import { execFile }") && !ext_src.contains("execFileSync"),
        "Pi Hook 扩展必须使用异步 execFile 而非同步 execFileSync"
    );
    assert!(
        ext_src.contains("await runZfHook('pre-tool'")
            || ext_src.contains("await runZfHook(\"pre-tool\""),
        "pre-tool 必须 await 异步 runZfHook"
    );
    std::fs::write(tmp.path().join("zf-hook-ext.mjs"), &ext_src).unwrap();

    let runner = tmp.path().join("verify-async-loop.mjs");
    std::fs::write(
        &runner,
        r#"
import ext from './zf-hook-ext.mjs';

const handlers = {};
ext({ on(name, fn) { handlers[name] = fn; } });
const toolCall = handlers['tool_call'];

// 场景 A：等待 600ms 的异步 Hook 时，40ms 定时器心跳必须正常触发多次。
process.env.ZF_BIN = process.env.DELAYED_OK_ZF;
let ticksOk = 0;
const timerOk = setInterval(() => { ticksOk += 1; }, 40);
const allowRes = await toolCall({ toolName: 'read', input: { path: 'a.txt' } });
clearInterval(timerOk);
if (allowRes?.block) {
  throw new Error('未超时 allow hook 不应拦截: ' + JSON.stringify(allowRes));
}
if (ticksOk < 5) {
  throw new Error(`Node 事件循环疑似被同步阻塞，600ms 内心跳仅 ${ticksOk} 次`);
}

// 场景 B：1.5s 阻塞超过 1s 门限时，心跳仍应递增且结果严格 Fail-Closed 拦截。
process.env.ZF_BIN = process.env.TIMEOUT_ZF;
let ticksTimeout = 0;
const timerTimeout = setInterval(() => { ticksTimeout += 1; }, 40);
const timeoutRes = await toolCall({ toolName: 'read', input: { path: 'b.txt' } });
clearInterval(timerTimeout);
if (!timeoutRes?.block || !String(timeoutRes.reason || '').includes('fail-closed')) {
  throw new Error('超时必须严格 fail-closed 拦截: ' + JSON.stringify(timeoutRes));
}
if (ticksTimeout < 8) {
  throw new Error(`超时等待期间 Node 事件循环疑似阻塞，心跳仅 ${ticksTimeout} 次`);
}

console.log(`ASYNC_HOOK_OK ticksOk=${ticksOk} ticksTimeout=${ticksTimeout}`);
"#,
    )
    .unwrap();

    let mut node_cmd = tokio::process::Command::new("node");
    configure_isolated_command(&mut node_cmd);
    let output = node_cmd
        .arg(&runner)
        .current_dir(&ws)
        .env("ZF_WORKSPACE_ROOT", &ws)
        .env("DELAYED_OK_ZF", &delayed_ok_zf)
        .env("TIMEOUT_ZF", &timeout_zf)
        .output()
        .await
        .expect("运行 node 校验异步 pre-tool 事件循环失败");
    assert!(
        output.status.success(),
        "异步 Hook 校验失败: stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("ASYNC_HOOK_OK"));
}

#[cfg(unix)]
#[tokio::test]
async fn pi_auth_status_checks_rpc_models_and_auth_json_honestly() {
    use std::os::unix::fs::PermissionsExt;
    use zf_contracts::zeroflow_runtime::types::AuthState;

    let tmp = tempfile::tempdir().unwrap();
    let agent_dir = tmp.path().join("pi-agent");
    std::fs::create_dir_all(&agent_dir).unwrap();

    let make_pi_mock = |name: &str, models_resp: &str| {
        let p = tmp.path().join(name);
        let script = format!(
            r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pi 0.9.0"
  exit 0
fi
if [ "$1" = "--help" ]; then
  echo "Usage: pi --mode rpc"
  exit 0
fi
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_available_models"'*)
      printf '{models_resp}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"commands":[]}}}}\n' "$id"
      ;;
  esac
done
"#
        );
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };

    let empty_models_bin = make_pi_mock(
        "mock-pi-empty",
        r#"{"type":"response","id":"%s","success":true,"data":{"models":[]}}"#,
    );
    let has_models_bin = make_pi_mock(
        "mock-pi-models",
        r#"{"type":"response","id":"%s","success":true,"data":{"models":[{"id":"gpt-5","provider":"openai"}]}}"#,
    );
    let fail_models_bin = make_pi_mock(
        "mock-pi-fail-rpc",
        r#"{"type":"response","id":"%s","success":false,"error":"rpc error"}"#,
    );

    let cleared_env = |extra: &[(&str, &str)]| {
        let mut env = vec![EnvPair {
            key: "PI_CODING_AGENT_DIR".into(),
            value: agent_dir.display().to_string(),
        }];
        for k in [
            "OPENAI_API_KEY",
            "ANTHROPIC_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "OPENROUTER_API_KEY",
            "DEEPSEEK_API_KEY",
            "MISTRAL_API_KEY",
            "GROQ_API_KEY",
            "XAI_API_KEY",
            "ZHIPU_API_KEY",
            "DASHSCOPE_API_KEY",
            "MOONSHOT_API_KEY",
            "AZURE_OPENAI_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "TOGETHER_API_KEY",
            "FIREWORKS_API_KEY",
            "CEREBRAS_API_KEY",
            "MINIMAX_API_KEY",
            "VOLCENGINE_API_KEY",
            "ARK_API_KEY",
            "PI_API_KEY",
        ] {
            env.push(EnvPair {
                key: k.into(),
                value: String::new(),
            });
        }
        for (k, v) in extra {
            env.push(EnvPair {
                key: (*k).into(),
                value: (*v).into(),
            });
        }
        env
    };

    // 1. 空凭据 + RPC 明确返回空模型 -> Unauthenticated + login_hint: "pi login"
    std::fs::write(agent_dir.join("auth.json"), "{}").unwrap();
    let unauth = PiRuntimeImpl
        .probe_with_config(Some(empty_models_bin.display().to_string()), cleared_env(&[]))
        .await
        .unwrap();
    assert_eq!(unauth.auth.state, AuthState::Unauthenticated);
    assert_eq!(unauth.auth.login_hint.as_deref(), Some("pi login"));

    // 2. 空凭据 + RPC 失败无法确认 -> Unknown + login_hint: "pi login"
    let unknown = PiRuntimeImpl
        .probe_with_config(Some(fail_models_bin.display().to_string()), cleared_env(&[]))
        .await
        .unwrap();
    assert_eq!(unknown.auth.state, AuthState::Unknown);
    assert_eq!(unknown.auth.login_hint.as_deref(), Some("pi login"));

    // 3. auth.json 有有效凭据 -> Authenticated
    std::fs::write(
        agent_dir.join("auth.json"),
        r#"{"anthropic":{"type":"api_key","key":"sk-test-dummy"}}"#,
    )
    .unwrap();
    let by_file = PiRuntimeImpl
        .probe_with_config(Some(empty_models_bin.display().to_string()), cleared_env(&[]))
        .await
        .unwrap();
    assert_eq!(by_file.auth.state, AuthState::Authenticated);

    // 4. 空 auth.json + RPC 模型非空 -> Authenticated
    std::fs::write(agent_dir.join("auth.json"), "{}").unwrap();
    let by_models = PiRuntimeImpl
        .probe_with_config(Some(has_models_bin.display().to_string()), cleared_env(&[]))
        .await
        .unwrap();
    assert_eq!(by_models.auth.state, AuthState::Authenticated);

    // 5. 空 auth.json + 空模型 + 显式 Provider API Key -> Authenticated
    let by_env = PiRuntimeImpl
        .probe_with_config(
            Some(empty_models_bin.display().to_string()),
            cleared_env(&[("OPENAI_API_KEY", "sk-env-dummy")]),
        )
        .await
        .unwrap();
    assert_eq!(by_env.auth.state, AuthState::Authenticated);
}

#[cfg(unix)]
#[tokio::test]
async fn pi_probe_commands_merges_local_dot_pi_prompts_and_session_emits_commands_updated() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let agent_dir = tmp.path().join("pi-agent");
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(ws.join(".pi/prompts")).unwrap();
    std::fs::create_dir_all(agent_dir.join("prompts")).unwrap();
    std::fs::create_dir_all(&stage).unwrap();

    std::fs::write(
        ws.join(".pi/prompts/ship.md"),
        "---\ndescription: Ship release\nargument-hint: \"{{env}}\"\n---\nShip to {{env}}\n",
    )
    .unwrap();
    std::fs::write(
        agent_dir.join("prompts/global-tip.md"),
        "---\ndescription: Global tip\n---\nKeep changes minimal\n",
    )
    .unwrap();
    // 同名命令与主命令冲突且主命令已有 argument_hint：不得把主命令 insert_only 翻转为 true。
    std::fs::write(
        ws.join(".pi/prompts/existing.md"),
        "---\ndescription: Local dup\nargument-hint: \"{{x}}\"\n---\nRun {{x}}\n",
    )
    .unwrap();

    let mock_bin = tmp.path().join("mock-pi-cmds");
    let script = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"sessionFile":"/tmp/pi-cmds.jsonl"}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{"type":"response","id":"%s","success":true,"data":{"commands":[{"name":"existing","description":"Primary","argumentHint":"[arg]","source":"command","location":"builtin"},{"name":"mcp__docs__search","description":"Search docs","source":"prompt","location":"mcp"}]}}\n' "$id"
      ;;
  esac
done
"#;
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let env = vec![EnvPair {
        key: "PI_CODING_AGENT_DIR".into(),
        value: agent_dir.display().to_string(),
    }];
    let cmds = PiRuntimeImpl
        .probe_commands(
            Some(ws.display().to_string()),
            Some(mock_bin.display().to_string()),
            env.clone(),
        )
        .await
        .unwrap();
    assert!(cmds.iter().any(|c| c.name == "ship" && c.insert_only));
    assert!(cmds.iter().any(|c| c.name == "global-tip"));
    assert!(cmds.iter().any(|c| c.name == "existing" && !c.insert_only));
    assert!(cmds
        .iter()
        .any(|c| c.name == "mcp__docs__search" && c.kind == "mcp_prompt"));

    let mut spec = base_open_spec(&ws, &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    spec.env = env;
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    let emitted = tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(Ok(ev)) = rx.recv().await {
            if let AgentEvent::CommandsUpdated(list) = ev {
                return Some(list);
            }
        }
        None
    })
    .await
    .expect("等待 Pi CommandsUpdated 超时")
    .expect("Pi 会话打开后必须发射 CommandsUpdated");

    assert!(emitted.iter().any(|c| c.name == "ship"));
    assert!(emitted.iter().any(|c| c.name == "global-tip"));
    assert!(emitted
        .iter()
        .any(|c| c.name == "mcp__docs__search" && c.kind == "mcp_prompt"));
    let _ = session.close(InvokeOpts::default()).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pi_update_options_supports_clear_reasoning_effort() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage).unwrap();
    let rpc_log = tmp.path().join("rpc.log");
    let mock_bin = tmp.path().join("mock-pi-clear-effort");
    let script = format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  id=$(printf "%s" "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"sessionFile":"/tmp/pi-clear.jsonl"}}}}\n' "$id"
      ;;
    *'"type":"get_commands"'*)
      printf '{{"type":"response","id":"%s","success":true,"data":{{"commands":[]}}}}\n' "$id"
      ;;
  esac
done
"#,
        rpc_log = rpc_log.display()
    );
    std::fs::write(&mock_bin, script).unwrap();
    std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut spec = base_open_spec(tmp.path(), &stage);
    spec.binary_path = Some(mock_bin.display().to_string());
    let session = AgentSession::local(PiWarmSession::open(spec, mock_bin).await.unwrap());

    let outcome = session
        .update_options(
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: true,
                permission_mode: None,
                interaction_mode: None,
                extra_options: Vec::new(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(
        matches!(outcome, WitResult::Ok(OptionUpdateOutcome::RequiresRestart)),
        "Pi RPC 不支持重置为模型默认思考强度时应诚实返回 RequiresRestart，实际: {outcome:?}"
    );
    let _ = session.close(InvokeOpts::default()).await.unwrap();

    let rpc_text = std::fs::read_to_string(&rpc_log).unwrap();
    assert!(
        !rpc_text.contains(r#""type":"set_thinking_level""#),
        "clear_reasoning_effort 不应发送伪造的 set_thinking_level"
    );
}

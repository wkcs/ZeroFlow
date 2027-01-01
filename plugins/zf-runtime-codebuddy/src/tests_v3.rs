//! CodeBuddy v3 适配器二期真实探测、命令合并、诚实认证与会话选项回归测试。

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use zf_contracts::zeroflow_runtime::adapter::Adapter;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AuthState, EnvPair, InteractionMode, OptionPatch, OptionUpdateOutcome, OptionValue,
    SessionOpenSpec, ToolPolicySpec, TurnRequest,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::CodeBuddyRuntimeImpl;

fn sample_open_spec(stage_dir: &Path, bin: &Path, env: Vec<EnvPair>) -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: stage_dir.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: "default".into(),
        reasoning_effort: Some("high".into()),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: Some(bin.display().to_string()),
        extra_args: vec![],
        system_prompt: String::new(),
        env,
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

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn codebuddy_does_not_fabricate_reasoning_effort_when_probe_models_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cb-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let bin = tmp.path().join("fake-cb-empty");
    write_exec_script(
        &bin,
        r#"#!/usr/bin/env python3
import sys
args = sys.argv[1:]
if args == ["--version"]:
    print("codebuddy 2.3.0")
    sys.exit(0)
if args == ["--help"]:
    print("  --permission-mode <mode>  Choices: acceptEdits, default, plan.")
    sys.exit(0)
if args == ["--acp"]:
    sys.exit(1)
sys.exit(1)
"#,
    );

    let env = vec![EnvPair {
        key: "CODEBUDDY_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    let info = CodeBuddyRuntimeImpl
        .probe_with_config(Some(bin.display().to_string()), env)
        .await
        .unwrap();
    assert!(info.online);
    assert!(info.models.is_empty());
    assert!(
        !info.capabilities.supports_reasoning_effort,
        "模型目录为空时严禁虚标 supports_reasoning_effort"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn codebuddy_probe_commands_returns_acp_and_local_commands_instead_of_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cb-cfg");
    let cwd = tmp.path().join("workspace");
    std::fs::create_dir_all(cfg_dir.join("commands")).unwrap();
    std::fs::create_dir_all(cwd.join(".codebuddy/commands")).unwrap();

    // 用户级与项目级同名命令验证项目级覆写；另置一个用户独有命令。
    std::fs::write(
        cfg_dir.join("commands/deploy.md"),
        "---\ndescription: User deploy\n---\nDeploy base\n",
    )
    .unwrap();
    std::fs::write(
        cwd.join(".codebuddy/commands/deploy.md"),
        "---\ndescription: Project deploy\n---\nDeploy {{env}}\n",
    )
    .unwrap();
    std::fs::write(
        cfg_dir.join("commands/personal.md"),
        "---\ndescription: Personal note\n---\nTake note\n",
    )
    .unwrap();

    let bin = tmp.path().join("fake-cb-acp");
    write_exec_script(
        &bin,
        r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("codebuddy 2.4.0")
    sys.exit(0)
if args == ["--help"]:
    print("  --permission-mode <mode>  Choices: acceptEdits, default, plan.")
    sys.exit(0)
if args == ["--acp"]:
    for raw in sys.stdin:
        msg = json.loads(raw)
        rid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
            }), flush=True)
        elif method == "session/new":
            print(json.dumps({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [
                            {"name": "plan", "description": "Enter plan mode"},
                            {"name": "mcp__docs__search", "description": "Search docs"}
                        ]
                    }
                }
            }), flush=True)
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": rid,
                "result": {
                    "sessionId": "cb-acp-1",
                    "models": {
                        "currentModelId": "cb-pro",
                        "availableModels": [
                            {"modelId": "cb-pro", "name": "CB Pro"}
                        ]
                    }
                }
            }), flush=True)
        elif method in ("session/close", "session/delete"):
            print(json.dumps({"jsonrpc": "2.0", "id": rid, "result": {}}), flush=True)
            sys.exit(0)
"#,
    );

    let env = vec![EnvPair {
        key: "CODEBUDDY_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];

    // probe_with_config 不得丢弃 cat.slash_commands，且不得虚标思考能力。
    let info = CodeBuddyRuntimeImpl
        .probe_with_config(Some(bin.display().to_string()), env.clone())
        .await
        .unwrap();
    assert!(
        info.slash_commands.iter().any(|c| c.name == "plan"),
        "probe_with_config 必须保留 cat.slash_commands: {:?}",
        info.slash_commands
    );
    assert!(
        info.slash_commands
            .iter()
            .any(|c| c.name == "mcp__docs__search" && c.kind == "mcp_prompt"),
        "probe_with_config 必须将 mcp__* 归类为 mcp_prompt: {:?}",
        info.slash_commands
    );
    assert!(!info.capabilities.supports_reasoning_effort);

    // probe_commands 合并 ACP 命令与项目/用户本地 Markdown 命令。
    let cmds = CodeBuddyRuntimeImpl
        .probe_commands(
            Some(cwd.display().to_string()),
            Some(bin.display().to_string()),
            env,
        )
        .await
        .unwrap();
    assert!(cmds.iter().any(|c| c.name == "plan"));
    assert!(cmds
        .iter()
        .any(|c| c.name == "mcp__docs__search" && c.kind == "mcp_prompt"));
    let deploy = cmds.iter().find(|c| c.name == "deploy").expect("应扫描到项目 deploy 命令");
    assert_eq!(deploy.source.as_deref(), Some("project"));
    assert_eq!(deploy.description.as_deref(), Some("Project deploy"));
    assert!(deploy.insert_only);
    let personal = cmds
        .iter()
        .find(|c| c.name == "personal")
        .expect("应扫描到用户 personal 命令");
    assert_eq!(personal.source.as_deref(), Some("user"));
}

#[cfg(unix)]
#[tokio::test]
async fn codebuddy_auth_status_reports_unknown_without_credentials() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cb-empty-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let bin = tmp.path().join("fake-cb-auth");
    write_exec_script(
        &bin,
        r#"#!/usr/bin/env python3
import sys
args = sys.argv[1:]
if args == ["--version"]:
    print("codebuddy 2.3.0")
    sys.exit(0)
if args == ["--help"]:
    print("  --permission-mode <mode>  Choices: default, plan.")
    sys.exit(0)
sys.exit(1)
"#,
    );

    let no_cred_env = vec![
        EnvPair {
            key: "CODEBUDDY_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        },
        // 显式置空覆写，防止宿主机 shell 环境变量导致测试结果抖动。
        EnvPair {
            key: "CODEBUDDY_API_KEY".into(),
            value: String::new(),
        },
    ];
    let unknown_info = CodeBuddyRuntimeImpl
        .probe_with_config(Some(bin.display().to_string()), no_cred_env)
        .await
        .unwrap();
    assert!(unknown_info.online);
    assert_eq!(unknown_info.auth.state, AuthState::Unknown);
    assert_eq!(
        unknown_info.auth.login_hint.as_deref(),
        Some("codebuddy login")
    );

    let api_key_env = vec![
        EnvPair {
            key: "CODEBUDDY_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        },
        EnvPair {
            key: "CODEBUDDY_API_KEY".into(),
            value: "sk-test-token".into(),
        },
    ];
    let auth_info = CodeBuddyRuntimeImpl
        .probe_with_config(Some(bin.display().to_string()), api_key_env)
        .await
        .unwrap();
    assert_eq!(auth_info.auth.state, AuthState::Authenticated);
    assert_eq!(auth_info.auth.auth_method.as_deref(), Some("api_key"));
    assert!(auth_info.auth.login_hint.is_none());

    // 缺失可执行文件时应报 Unauthenticated。
    let missing_info = CodeBuddyRuntimeImpl
        .probe_with_config(Some(tmp.path().join("missing-cb").display().to_string()), vec![])
        .await
        .unwrap();
    if !missing_info.online {
        assert_eq!(missing_info.auth.state, AuthState::Unauthenticated);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn codebuddy_session_emits_commands_updated_and_handles_clear_reasoning_effort() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg_dir = tmp.path().join("cb-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let ctrl_log: PathBuf = tmp.path().join("cb-ctrl.log");
    let bin = tmp.path().join("fake-cb-session");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, sys
def emit(obj):
    print(json.dumps(obj), flush=True)
def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        rid = msg.get("request_id", "")
        log_ctrl(msg)
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{}}}}}})
        continue
    if msg.get("type") != "user":
        continue
    emit({{
        "type": "system",
        "subtype": "init",
        "session_id": "cb-sess-1",
        "commands": [
            {{"name": "/review", "description": "Review code"}},
            {{"name": "mcp__git__log", "description": "Show git log"}}
        ]
    }})
    emit({{"type": "result", "subtype": "success", "is_error": False, "result": "ok"}})
"#,
        ctrl_log = ctrl_log.display().to_string(),
    );
    write_exec_script(&bin, &script);

    let env = vec![EnvPair {
        key: "CODEBUDDY_CONFIG_DIR".into(),
        value: cfg_dir.display().to_string(),
    }];
    let spec = sample_open_spec(&tmp.path().join("stage"), &bin, env);
    let session = match CodeBuddyRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("open_session 失败: {e}"),
    };
    let mut rx = session.events(InvokeOpts::default()).await.unwrap();

    // 1. update_options 触发 clear_reasoning_effort + extra_options（并剥离 __zf_* 合成项）。
    let patch_res = session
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
                        id: " __zf_context".into(),
                        value: "1m".into(),
                    },
                ],
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(
        patch_res,
        WitResult::Ok(OptionUpdateOutcome::AppliedLive)
    ));

    // 2. start_turn 同步 extra_options_override 并接收 system/init 下发的 CommandsUpdated。
    let mut turn = plain_turn("hello");
    turn.extra_options_override = vec![OptionValue {
        id: "verbose_mode".into(),
        value: "false".into(),
    }];
    let tid = match session.start_turn(turn, InvokeOpts::default()).await.unwrap() {
        WitResult::Ok(id) => id,
        WitResult::Err(e) => panic!("start_turn 失败: {e}"),
    };

    let mut saw_commands_updated = false;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match ev {
            AgentEvent::CommandsUpdated(cmds) => {
                assert!(cmds.iter().any(|c| c.name == "review" && c.kind == "command"));
                assert!(cmds
                    .iter()
                    .any(|c| c.name == "mcp__git__log" && c.kind == "mcp_prompt"));
                saw_commands_updated = true;
            }
            AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
            _ => {}
        }
    }
    assert!(saw_commands_updated, "会话收到初始化命令列表时应发射 CommandsUpdated");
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
        "clear_reasoning_effort 应发送 apply_flag_settings {{ effortLevel: null }}: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("apply_flag_settings")
                && m.pointer("/request/settings/fast_mode") == Some(&Value::Bool(true))
                && m.pointer("/request/settings/__zf_context").is_none()
        }),
        "extra_options 应转换布尔值并剥离 __zf_* 前缀: {msgs:?}"
    );
    assert!(
        msgs.iter().any(|m| {
            m.pointer("/request/subtype").and_then(Value::as_str) == Some("apply_flag_settings")
                && m.pointer("/request/settings/verbose_mode") == Some(&Value::Bool(false))
        }),
        "start_turn 应同步 extra_options_override: {msgs:?}"
    );
}

#[test]
fn codebuddy_merge_slash_commands_does_not_flip_primary_insert_only_when_hint_present() {
    use zf_contracts::zeroflow_runtime::types::SlashCommandDescriptor;

    let primary = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: Some("Primary deploy".into()),
        argument_hint: Some("[env]".into()),
        kind: "command".into(),
        source: Some("acp".into()),
        aliases: Vec::new(),
        insert_only: false,
    }];
    let local = vec![SlashCommandDescriptor {
        name: "deploy".into(),
        description: Some("Local template".into()),
        argument_hint: Some("{{env}}".into()),
        kind: "command".into(),
        source: Some("project".into()),
        aliases: Vec::new(),
        insert_only: true,
    }];
    let merged = crate::merge_codebuddy_slash_commands(primary, local);
    assert_eq!(merged.len(), 1);
    assert!(!merged[0].insert_only, "主命令已有 argument_hint 时不得被重复项翻转为 insert_only");
    assert_eq!(merged[0].argument_hint.as_deref(), Some("[env]"));
}

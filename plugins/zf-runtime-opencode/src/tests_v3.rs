//! OpenCode 二期回归测试（三态认证白名单判定、ACP/本地命令合并、上下文窗口缓存与逐模型超时部分保留）。

use std::path::Path;
use std::time::Duration;

use zf_contracts::zeroflow_runtime::adapter::Adapter;
use zf_contracts::zeroflow_runtime::types::{AuthState, EnvPair};

use crate::{read_opencode_catalog_via_acp, OpenCodeRuntimeImpl};

#[cfg(unix)]
fn write_executable(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_auth_status_reads_auth_json_and_env_honestly() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_oc = tmp.path().join("fake-opencode-auth");
    write_executable(
        &fake_oc,
        r#"#!/usr/bin/env python3
import sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
sys.exit(0)
"#,
    );
    let cleared_provider_keys = || -> Vec<EnvPair> {
        [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GOOGLE_GENERATIVE_AI_API_KEY",
            "GEMINI_API_KEY",
            "OPENROUTER_API_KEY",
            "DEEPSEEK_API_KEY",
            "XAI_API_KEY",
            "ZHIPU_API_KEY",
            "GROQ_API_KEY",
            "MISTRAL_API_KEY",
            "MOONSHOT_API_KEY",
            "DASHSCOPE_API_KEY",
            "SILICONFLOW_API_KEY",
        ]
        .into_iter()
        .map(|k| EnvPair {
            key: k.into(),
            value: String::new(),
        })
        .collect()
    };

    let empty_home = tmp.path().join("empty-home");
    let empty_cfg = tmp.path().join("empty-cfg");
    let empty_data = tmp.path().join("empty-data");
    std::fs::create_dir_all(&empty_home).unwrap();
    std::fs::create_dir_all(&empty_cfg).unwrap();
    std::fs::create_dir_all(&empty_data).unwrap();

    let mk_env = |cfg: &Path, data: &Path, extra_key: Option<(&str, &str)>| {
        let mut env = cleared_provider_keys();
        if let Some((k, v)) = extra_key {
            env.push(EnvPair {
                key: k.into(),
                value: v.into(),
            });
        }
        env.extend([
            EnvPair {
                key: "HOME".into(),
                value: empty_home.display().to_string(),
            },
            EnvPair {
                key: "OPENCODE_CONFIG_DIR".into(),
                value: cfg.display().to_string(),
            },
            EnvPair {
                key: "XDG_DATA_HOME".into(),
                value: data.display().to_string(),
            },
            EnvPair {
                key: "XDG_CONFIG_HOME".into(),
                value: String::new(),
            },
        ]);
        env
    };

    // 1. 缺失 auth.json 且显式清空所有 API Key -> Unknown
    let info_unknown = OpenCodeRuntimeImpl
        .probe_with_config(
            Some(fake_oc.display().to_string()),
            mk_env(&empty_cfg, &empty_data, None),
        )
        .await
        .unwrap();
    assert_eq!(info_unknown.auth.state, AuthState::Unknown);
    assert_eq!(
        info_unknown.auth.login_hint.as_deref(),
        Some("opencode auth login")
    );

    // 2. 空 JSON `{}` 且无 Key -> Unauthenticated + login_hint
    std::fs::write(empty_cfg.join("auth.json"), "{}").unwrap();
    let info_unauth = OpenCodeRuntimeImpl
        .probe_with_config(
            Some(fake_oc.display().to_string()),
            mk_env(&empty_cfg, &empty_data, None),
        )
        .await
        .unwrap();
    assert_eq!(info_unauth.auth.state, AuthState::Unauthenticated);
    assert_eq!(
        info_unauth.auth.login_hint.as_deref(),
        Some("opencode auth login")
    );

    // 3. 元数据字段 / 空凭据字段 / 历史账号 / 未知结构绝不得误判为 Authenticated
    for (payload, expected) in [
        (r#"{"anthropic":{"type":"api","key":""}}"#, AuthState::Unauthenticated),
        (r#"{"token_type":"Bearer","access_token":""}"#, AuthState::Unauthenticated),
        (r#"{"active":"","old":["u@example.com"]}"#, AuthState::Unauthenticated),
        (r#"{"status":"logged_out"}"#, AuthState::Unknown),
    ] {
        std::fs::write(empty_cfg.join("auth.json"), payload).unwrap();
        let info = OpenCodeRuntimeImpl
            .probe_with_config(
                Some(fake_oc.display().to_string()),
                mk_env(&empty_cfg, &empty_data, None),
            )
            .await
            .unwrap();
        assert_ne!(
            info.auth.state,
            AuthState::Authenticated,
            "载荷 {payload} 绝不得误判为 Authenticated"
        );
        assert_eq!(
            info.auth.state, expected,
            "载荷 {payload} 预期 {expected:?}，实际 {:?}",
            info.auth
        );
    }

    // 4. $XDG_DATA_HOME/opencode/auth.json 含有效白名单凭据 -> Authenticated + provider 标签
    let data_oc = empty_data.join("opencode");
    std::fs::create_dir_all(&data_oc).unwrap();
    std::fs::write(
        data_oc.join("auth.json"),
        r#"{"anthropic":{"type":"api","key":"sk-ant-test"}}"#,
    )
    .unwrap();
    let info_file_auth = OpenCodeRuntimeImpl
        .probe_with_config(
            Some(fake_oc.display().to_string()),
            mk_env(&empty_cfg, &empty_data, None),
        )
        .await
        .unwrap();
    assert_eq!(info_file_auth.auth.state, AuthState::Authenticated);
    assert_eq!(info_file_auth.auth.auth_method.as_deref(), Some("auth_json"));
    assert!(info_file_auth
        .auth
        .account_label
        .as_deref()
        .is_some_and(|s| s.contains("anthropic")));

    // 5. 环境变量 OPENAI_API_KEY 非空 -> Authenticated
    let no_file_data = tmp.path().join("no-file-data");
    std::fs::create_dir_all(&no_file_data).unwrap();
    std::fs::write(empty_cfg.join("auth.json"), "{}").unwrap();
    let info_env_auth = OpenCodeRuntimeImpl
        .probe_with_config(
            Some(fake_oc.display().to_string()),
            mk_env(&empty_cfg, &no_file_data, Some(("OPENAI_API_KEY", "sk-openai-demo"))),
        )
        .await
        .unwrap();
    assert_eq!(info_env_auth.auth.state, AuthState::Authenticated);
    assert_eq!(info_env_auth.auth.auth_method.as_deref(), Some("env_api_key"));
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_probe_commands_merges_local_and_acp_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("proj");
    let cfg = tmp.path().join("oc-cfg");
    let cache = tmp.path().join("oc-cache");
    std::fs::create_dir_all(cwd.join(".opencode/commands")).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(cache.join("opencode")).unwrap();
    std::fs::write(
        cwd.join(".opencode/commands/local-deploy.md"),
        "---\ndescription: Local deploy command\n---\nDeploy $ARGUMENTS\n",
    )
    .unwrap();
    std::fs::write(
        cwd.join(".opencode/commands/plan.md"),
        "---\ndescription: Local plan template\n---\nPlan {{topic}}\n",
    )
    .unwrap();
    std::fs::write(
        cache.join("opencode/models.json"),
        r#"{"acme/demo-model":{"limit":{"context":128000}}}"#,
    )
    .unwrap();

    let fake_oc = tmp.path().join("fake-opencode-cmds");
    write_executable(
        &fake_oc,
        r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args and args[0] == "acp":
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {"sessionCapabilities": {"delete": {}}}
                }
            }), flush=True)
        elif method == "session/new":
            print(json.dumps({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "oc-cmd-s1",
                    "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [
                            {"name": "plan", "description": "Native ACP plan"},
                            {"name": "acp-review", "description": "ACP review"},
                            {"name": "mcp__gh__pr", "description": "GitHub PR prompt"}
                        ]
                    }
                }
            }), flush=True)
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "sessionId": "oc-cmd-s1",
                    "configOptions": [{
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "acme/demo-model",
                        "options": [{"value": "acme/demo-model", "name": "Demo Model"}]
                    }]
                }
            }), flush=True)
        elif method == "session/delete":
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}), flush=True)
"#,
    );

    let env = vec![
        EnvPair {
            key: "OPENCODE_CONFIG_DIR".into(),
            value: cfg.display().to_string(),
        },
        EnvPair {
            key: "XDG_CACHE_HOME".into(),
            value: cache.display().to_string(),
        },
    ];
    let cmds = OpenCodeRuntimeImpl
        .probe_commands(
            Some(cwd.display().to_string()),
            Some(fake_oc.display().to_string()),
            env.clone(),
        )
        .await
        .unwrap();
    let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
    assert!(names.contains(&"local-deploy"), "应包含本地命令: {names:?}");
    assert!(names.contains(&"acp-review"), "应包含 ACP 命令: {names:?}");
    assert!(names.contains(&"plan"), "应包含同名命令: {names:?}");
    let local_deploy = cmds.iter().find(|c| c.name == "local-deploy").unwrap();
    assert!(local_deploy.insert_only, "本地模板命令应标 insert_only");
    let plan = cmds.iter().find(|c| c.name == "plan").unwrap();
    assert!(
        !plan.insert_only,
        "次命令本地模板不得翻转 ACP 主命令的 insert_only: {plan:?}"
    );
    let mcp_cmd = cmds.iter().find(|c| c.name == "mcp__gh__pr").unwrap();
    assert_eq!(mcp_cmd.kind, "mcp_prompt");

    // 验证本地 models.json 为 ACP 未知 context_window 补齐上下文窗口
    let info = OpenCodeRuntimeImpl
        .probe_with_config(Some(fake_oc.display().to_string()), env)
        .await
        .unwrap();
    let demo = info
        .models
        .iter()
        .find(|m| m.id == "acme/demo-model")
        .unwrap();
    assert_eq!(demo.context_window, 128_000);
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_acp_probe_preserves_partial_catalog_on_per_model_timeout() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_oc = tmp.path().join("fake-opencode-slow-model");
    write_executable(
        &fake_oc,
        r#"#!/usr/bin/env python3
import json, sys, time
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {"sessionCapabilities": {"delete": {}}},
                "_meta": {"steering": {"supported": True}}
            }
        }), flush=True)
    elif method == "session/new":
        print(json.dumps({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "oc-slow-1",
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [{"name": "review", "description": "Review"}]
                }
            }
        }), flush=True)
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": mid,
            "result": {
                "sessionId": "oc-slow-1",
                "modes": {
                    "currentModeId": "build",
                    "availableModes": [{"id": "build", "name": "Build"}]
                },
                "configOptions": [
                    {
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "p/m1",
                        "options": [
                            {"value": "p/m1", "name": "Model 1"},
                            {"value": "p/m2", "name": "Model 2"},
                            {"value": "p/m3", "name": "Model 3"}
                        ]
                    },
                    {
                        "id": "effort",
                        "category": "thought_level",
                        "currentValue": "high",
                        "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]
                    }
                ]
            }
        }), flush=True)
    elif method == "session/set_config_option":
        # 模拟逐模型切换卡死，逼近总预算
        time.sleep(5)
    elif method == "session/delete":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}), flush=True)
"#,
    );

    let res = read_opencode_catalog_via_acp(&fake_oc, &[], Duration::from_millis(900)).await;
    assert_eq!(res.models.len(), 3, "逐模型探测超时绝不得丢弃已收集的模型列表");
    assert_eq!(res.models[0].supported_reasoning_efforts, vec!["low", "high"]);
    assert_eq!(res.permission_modes.len(), 1);
    assert_eq!(res.slash_commands.len(), 1);
    assert!(res.supports_steering);
}

#[cfg(unix)]
#[tokio::test]
async fn opencode_3a_acp_rejects_compact_even_when_server_broadcasts_compact_command() {
    use zf_contracts::zeroflow_runtime::types::{InteractionMode, SessionOpenSpec, ToolPolicySpec};
    use zpf_codec::WitResult;
    use zpf_sdk::InvokeOpts;

    let tmp = tempfile::tempdir().unwrap();
    let user_cfg = tmp.path().join("user-oc");
    std::fs::create_dir_all(&user_cfg).unwrap();
    let fake_oc = tmp.path().join("fake-opencode-compact-disabled");
    write_executable(
        &fake_oc,
        r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args and args[0] == "acp":
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
        elif method == "session/new":
            print(json.dumps({
                "jsonrpc":"2.0","method":"session/update",
                "params":{"sessionId":"oc-c1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Compact"}]}}
            }), flush=True)
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"oc-c1"}}), flush=True)
        elif method in ("session/close", "session/delete"):
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
    );

    let spec = SessionOpenSpec {
        cwd: tmp.path().display().to_string(),
        stage_dir: tmp.path().join("stage").display().to_string(),
        model: "default".into(),
        reasoning_effort: None,
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: vec![],
        binary_path: Some(fake_oc.display().to_string()),
        extra_args: vec![],
        system_prompt: String::new(),
        env: vec![EnvPair {
            key: "OPENCODE_CONFIG_DIR".into(),
            value: user_cfg.display().to_string(),
        }],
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
    let sess = match OpenCodeRuntimeImpl.open_session(spec).await.unwrap() {
        WitResult::Ok(s) => s,
        WitResult::Err(e) => panic!("{e}"),
    };
    let res = sess.compact(None, InvokeOpts::default()).await.unwrap();
    assert!(
        matches!(res, WitResult::Err(_)),
        "OpenCode 3A 声明 supports_compact=false，即使服务端广播 compact 命令仍必返 Err: {res:?}"
    );
    let _ = sess.close(InvokeOpts::default()).await.unwrap();
}

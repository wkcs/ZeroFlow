//! ZeroFlow 原生实时 Hook 执行器（`zf hook <pre-tool|session-start|stop|post-tool>`）。
//!
//! 从 stdin 读取 Runtime（如 Claude Code）传入的标准 Hook JSON，快速执行本地安全红线检查并按需通过
//! 本地受权 IPC 同步咨询宿主（ZPF 扩展 Hook / 实时节点状态 / 交付件齐全性 / 旁路审计），
//! 并将标准结构化 Hook JSON 输出到 stdout。零 Bash / Python / Node 外部依赖。

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use serde_json::{json, Value};
use zf_contracts::hook_rules::{evaluate_pre_tool, PreToolRuleOptions, PreToolVerdict};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_host::send_ipc_request;

const MAX_STOP_BLOCKS: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEventKind {
    PreTool,
    SessionStart,
    Stop,
    PostTool,
}

#[derive(Debug, Clone)]
pub struct HookEnvContext {
    pub socket: Option<String>,
    pub token: Option<String>,
    pub workspace_root: Option<PathBuf>,
    pub stage_dir: Option<PathBuf>,
    pub flow_id: Option<String>,
    pub node_id: Option<String>,
    pub rule_opts: PreToolRuleOptions,
}

impl HookEnvContext {
    pub fn from_env(socket_override: Option<String>, token_override: Option<String>) -> Self {
        let workspace_root = std::env::var("ZF_WORKSPACE")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let stage_dir = std::env::var("ZF_STAGE_DIR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);
        let disallow_native_ask = env_bool("ZF_DISALLOW_NATIVE_ASK", true);
        let disallow_native_subagent = env_bool("ZF_DISALLOW_NATIVE_SUBAGENT", false);
        let readonly_zeroflow = env_bool("ZF_READONLY_ZEROFLOW", true);
        let allow_shell = env_bool("ZF_ALLOW_SHELL", true);
        let zf_bin = std::env::var("ZF_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        Self {
            socket: socket_override.or_else(|| std::env::var("ZF_SOCKET").ok()),
            token: token_override.or_else(|| std::env::var("ZF_RUN_TOKEN").ok()),
            workspace_root: workspace_root.clone(),
            stage_dir,
            flow_id: std::env::var("ZF_FLOW_ID").ok(),
            node_id: std::env::var("ZF_NODE_ID").ok(),
            rule_opts: PreToolRuleOptions {
                workspace_root,
                disallow_native_ask,
                disallow_native_subagent,
                readonly_zeroflow,
                allow_shell,
                zf_bin,
            },
        }
    }
}

fn env_bool(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => default,
    }
}

/// 从 stdin 读取 JSON 并运行指定 Hook，将结果 JSON 写入 stdout。
pub async fn run_hook_cli(
    event: HookEventKind,
    socket_override: Option<String>,
    token_override: Option<String>,
) -> Result<()> {
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let env_ctx = HookEnvContext::from_env(socket_override, token_override);
    let out = execute_hook_event(event, raw.trim(), &env_ctx).await;
    println!("{}", serde_json::to_string(&out)?);
    Ok(())
}

/// 核心纯逻辑入口（同时供 CLI 与集成测试调用）。
pub async fn execute_hook_event(
    event: HookEventKind,
    stdin_json: &str,
    env: &HookEnvContext,
) -> Value {
    let payload: Value = if stdin_json.is_empty() {
        json!({})
    } else {
        serde_json::from_str(stdin_json).unwrap_or_else(|_| json!({}))
    };

    match event {
        HookEventKind::PreTool => handle_pre_tool(&payload, env).await,
        HookEventKind::SessionStart => handle_session_start(&payload, env).await,
        HookEventKind::Stop => handle_stop(&payload, env).await,
        HookEventKind::PostTool => handle_post_tool(&payload, env).await,
    }
}

async fn handle_pre_tool(payload: &Value, env: &HookEnvContext) -> Value {
    let tool_name = payload
        .get("tool_name")
        .or_else(|| payload.get("toolName"))
        .or_else(|| payload.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let call_id = payload
        .get("tool_use_id")
        .or_else(|| payload.get("call_id"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let args_val = payload
        .get("tool_input")
        .or_else(|| payload.get("toolInput"))
        .or_else(|| payload.get("arguments"))
        .or_else(|| payload.get("input"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let arguments_json = match args_val {
        Value::String(s) => s,
        other => other.to_string(),
    };

    // 1. 零延迟本地规则快路径（不依赖 IPC，即便宿主繁忙也严格守护核心红线）
    if let PreToolVerdict::Deny(reason) =
        evaluate_pre_tool(tool_name, &arguments_json, &env.rule_opts)
    {
        return pre_tool_deny(&reason);
    }

    // 2. 可选同步咨询宿主 IPC（执行 ZPF `zeroflow:hook` 扩展插件策略与 flow security_floor）
    if let (Some(sock), Some(tok)) = (&env.socket, &env.token) {
        let req = IpcEnvelope {
            token: tok.clone(),
            command: IpcCommand::HookPreTool {
                tool_name: tool_name.to_string(),
                arguments_json,
                call_id,
            },
        };
        if let Ok(Ok(IpcResponse::Ok { data })) =
            tokio::time::timeout(Duration::from_millis(1500), send_ipc_request(sock, &req)).await
        {
            if data.get("decision").and_then(|v| v.as_str()) == Some("deny") {
                let reason = data
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("ZeroFlow 安全策略拦截了该工具调用");
                return pre_tool_deny(reason);
            }
        }
    }

    json!({})
}

fn pre_tool_deny(reason: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }
    })
}

async fn handle_session_start(payload: &Value, env: &HookEnvContext) -> Value {
    let source = payload
        .get("source")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    if let (Some(sock), Some(tok)) = (&env.socket, &env.token) {
        let req = IpcEnvelope {
            token: tok.clone(),
            command: IpcCommand::HookSessionStart {
                source: source.clone(),
            },
        };
        if let Ok(Ok(IpcResponse::Ok { data })) =
            tokio::time::timeout(Duration::from_millis(1500), send_ipc_request(sock, &req)).await
        {
            if let Some(ctx) = data.get("additional_context").and_then(|v| v.as_str()) {
                return json!({
                    "hookSpecificOutput": {
                        "hookEventName": "SessionStart",
                        "additionalContext": ctx,
                    }
                });
            }
        }
    }

    // IPC 不可达时的轻量保底上下文
    let flow = env.flow_id.as_deref().unwrap_or("unknown");
    let node = env.node_id.as_deref().unwrap_or("unknown");
    let src = source.as_deref().unwrap_or("startup");
    let fallback = format!(
        "[ZeroFlow SessionStart/{src}] flow=`{flow}` node=`{node}`\n\
         核心铁律：先执行 `zf context`；严禁直写 .zeroflow/；人工提问/审核/权限必须走 `zf_ask` / `zf_review_request` / `zf_permission_request`（或同源 CLI，收到 suspended_waiting_human/退出码 5 立即正常退出等待唤醒）；交付件用 `zf artifact register` 登记，完成后主动执行 `zf node finish` 收口。"
    );
    json!({
        "hookSpecificOutput": {
            "hookEventName": "SessionStart",
            "additionalContext": fallback,
        }
    })
}

async fn handle_stop(payload: &Value, env: &HookEnvContext) -> Value {
    let stop_hook_active = payload
        .get("stop_hook_active")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // 防止单会话因极端情况死循环：超过最大阻断次数后直接放行
    if let Some(stage_dir) = &env.stage_dir {
        if read_stop_block_count(stage_dir) >= MAX_STOP_BLOCKS {
            return json!({});
        }
    }

    if let (Some(sock), Some(tok)) = (&env.socket, &env.token) {
        let req = IpcEnvelope {
            token: tok.clone(),
            command: IpcCommand::HookStop { stop_hook_active },
        };
        if let Ok(Ok(IpcResponse::Ok { data })) =
            tokio::time::timeout(Duration::from_millis(2000), send_ipc_request(sock, &req)).await
        {
            if data.get("decision").and_then(|v| v.as_str()) == Some("block") {
                if let Some(stage_dir) = &env.stage_dir {
                    increment_stop_block_count(stage_dir);
                }
                let reason = data
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("请补齐必填交付件并执行 `zf node finish` 后再结束回合。");
                return json!({
                    "decision": "block",
                    "reason": reason,
                });
            }
        }
    }

    json!({})
}

async fn handle_post_tool(payload: &Value, env: &HookEnvContext) -> Value {
    let tool_name = payload
        .get("tool_name")
        .or_else(|| payload.get("toolName"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let call_id = payload
        .get("tool_use_id")
        .or_else(|| payload.get("call_id"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let is_error = payload
        .get("is_error")
        .and_then(|v| v.as_bool())
        .or_else(|| {
            payload
                .get("tool_response")
                .and_then(|r| r.get("is_error"))
                .and_then(|v| v.as_bool())
        })
        .unwrap_or(false);
    let raw_out = payload
        .get("tool_response")
        .or_else(|| payload.get("output"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let output_preview: String = raw_out.chars().take(500).collect();

    if let (Some(sock), Some(tok)) = (&env.socket, &env.token) {
        let req = IpcEnvelope {
            token: tok.clone(),
            command: IpcCommand::HookPostTool {
                tool_name: tool_name.to_string(),
                call_id,
                is_error,
                output_preview,
            },
        };
        let _ =
            tokio::time::timeout(Duration::from_millis(1200), send_ipc_request(sock, &req)).await;
    }

    json!({})
}

fn stop_counter_path(stage_dir: &Path) -> PathBuf {
    stage_dir.join(".zf-stop-blocks")
}

fn read_stop_block_count(stage_dir: &Path) -> u32 {
    std::fs::read_to_string(stop_counter_path(stage_dir))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

fn increment_stop_block_count(stage_dir: &Path) {
    let next = read_stop_block_count(stage_dir).saturating_add(1);
    let _ = std::fs::write(stop_counter_path(stage_dir), next.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local_env() -> HookEnvContext {
        HookEnvContext {
            socket: None,
            token: None,
            workspace_root: Some(PathBuf::from("/ws")),
            stage_dir: None,
            flow_id: Some("f1".into()),
            node_id: Some("n1".into()),
            rule_opts: PreToolRuleOptions {
                workspace_root: Some(PathBuf::from("/ws")),
                disallow_native_ask: true,
                disallow_native_subagent: false,
                readonly_zeroflow: true,
                allow_shell: true,
                zf_bin: None,
            },
        }
    }

    #[tokio::test]
    async fn pre_tool_denies_zeroflow_write_and_allows_source_mentioning_zeroflow() {
        let env = local_env();
        let deny = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool_name":"Write","tool_input":{"file_path":".zeroflow/flows/1/README.md","content":"x"}}"#,
            &env,
        )
        .await;
        assert_eq!(
            deny["hookSpecificOutput"]["permissionDecision"].as_str(),
            Some("deny")
        );

        let allow = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs","old_string":"a","new_string":"// .zeroflow comment"}}"#,
            &env,
        )
        .await;
        assert!(allow.get("hookSpecificOutput").is_none());
    }

    #[tokio::test]
    async fn pre_tool_denies_ask_user_question() {
        let env = local_env();
        let deny = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool_name":"AskUserQuestion","tool_input":{"question":"hi"}}"#,
            &env,
        )
        .await;
        assert_eq!(
            deny["hookSpecificOutput"]["permissionDecision"].as_str(),
            Some("deny")
        );
    }

    #[tokio::test]
    async fn session_start_returns_additional_context() {
        let env = local_env();
        let out = execute_hook_event(
            HookEventKind::SessionStart,
            r#"{"source":"compact"}"#,
            &env,
        )
        .await;
        let ctx = out["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("compact"));
        assert!(ctx.contains("zf context"));
        assert!(ctx.contains("zf node finish"));
    }

    #[tokio::test]
    async fn pre_tool_enforces_zf_only_when_allow_shell_false() {
        let mut env = local_env();
        env.rule_opts.allow_shell = false;
        env.rule_opts.zf_bin = Some("/usr/local/bin/zf".into());

        let allow = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool_name":"Bash","tool_input":{"command":"zf flow status"}}"#,
            &env,
        )
        .await;
        assert!(allow.get("hookSpecificOutput").is_none());

        let deny = execute_hook_event(
            HookEventKind::PreTool,
            r#"{"tool_name":"Bash","tool_input":{"command":"zf flow status && rm -rf /tmp/x"}}"#,
            &env,
        )
        .await;
        assert_eq!(
            deny["hookSpecificOutput"]["permissionDecision"].as_str(),
            Some("deny")
        );
    }
}

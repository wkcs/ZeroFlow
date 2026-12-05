//! ZeroFlow 内置强制安全 Hook 插件：`protect-zeroflow-dir`、`block-native-subagent-and-ask`、`stop-deliverable-guard`。

use zf_contracts::zeroflow_hook::{
    interceptor::{self, Interceptor, InterceptorServer},
    types::{HookContext, HookDecision, ToolInvocation},
};
use zpf_sdk::prelude::*;

const NATIVE_DISALLOWED_TOOLS: &[&str] = &[
    "Agent",
    "Task",
    "AskUserQuestion",
    "spawn_agent",
    "create_subagent",
    "ask_user",
];

struct BuiltinHookImpl {
    ctx: HostContext,
}

#[zpf_sdk::async_trait]
impl Interceptor for BuiltinHookImpl {
    async fn before_tool(&self, _hctx: HookContext, call: ToolInvocation) -> Result<HookDecision> {
        // 1. 禁止原生 Subagent 与 Ask 工具
        if NATIVE_DISALLOWED_TOOLS
            .iter()
            .any(|t| t.eq_ignore_ascii_case(&call.tool_name))
        {
            return Ok(HookDecision::Deny(format!(
                "ZeroFlow 禁止调用 Runtime 原生工具 `{}`；请通过 `zf ask` 发起审批，或由编排 Agent 派发节点。",
                call.tool_name
            )));
        }

        // 2. 保护 .zeroflow 目录只读（拦截文件写/编辑/Shell 重定向）
        if is_mutating_tool(&call.tool_name) && touches_zeroflow_path(&call.arguments_json) {
            return Ok(HookDecision::Deny(
                "`.zeroflow` 对所有 AI 严格只读！请将文件写入 `$ZF_STAGE_DIR` 后通过 `zf artifact register` 登记。".into(),
            ));
        }

        Ok(HookDecision::Allow)
    }

    async fn after_tool(
        &self,
        hctx: HookContext,
        call: ToolInvocation,
        is_error: bool,
        _output: String,
    ) -> Result<()> {
        if is_error {
            self.ctx.log(
                LogLevel::Warn,
                &format!(
                    "[flow={} node={}] 工具 `{}` 执行报错",
                    hctx.flow_id, hctx.node_id, call.tool_name
                ),
            );
        }
        Ok(())
    }

    async fn before_stop(
        &self,
        _hctx: HookContext,
        pending_artifacts: Vec<String>,
        has_open_approval: bool,
    ) -> Result<HookDecision> {
        if !pending_artifacts.is_empty() && !has_open_approval {
            return Ok(HookDecision::Deny(format!(
                "尚有必填交付件未登记 ({:?}) 且无挂起中的审批单；禁止直接停下提问或退出，请补齐 `zf artifact register` 或发起 `zf ask`。",
                pending_artifacts
            )));
        }
        Ok(HookDecision::Allow)
    }
}

fn is_mutating_tool(tool_name: &str) -> bool {
    let lower = tool_name.to_ascii_lowercase();
    lower.contains("write")
        || lower.contains("edit")
        || lower.contains("delete")
        || lower.contains("bash")
        || lower.contains("shell")
        || lower.contains("exec")
        || lower.contains("run_command")
}

fn touches_zeroflow_path(args_json: &str) -> bool {
    let lower = args_json.to_ascii_lowercase();
    if !lower.contains(".zeroflow") {
        return false;
    }
    // 允许对 .zeroflow 的只读检查命令（如 cat/ls/Get-Content），但如果是写工具或含写入/重定向符号一律拦截
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(args_json) {
        if v.get("path")
            .or_else(|| v.get("file_path"))
            .or_else(|| v.get("target"))
            .and_then(|s| s.as_str())
            .is_some_and(|p| p.contains(".zeroflow"))
        {
            return true;
        }
        if let Some(cmd) = v.get("command").and_then(|s| s.as_str()) {
            let cmd_l = cmd.to_ascii_lowercase();
            let write_ops = [">", "tee ", "rm ", "mv ", "cp ", "mkdir ", "touch ", "sed -i", "set-content", "out-file"];
            if cmd_l.contains(".zeroflow") && write_ops.iter().any(|op| cmd_l.contains(op)) {
                return true;
            }
            return false;
        }
    }
    true
}

pub struct BuiltinHookPlugin {
    server: InterceptorServer<BuiltinHookImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for BuiltinHookPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        ctx.register(interceptor::INTERFACE, &interceptor::register_attributes())?;
        Ok(Self {
            server: interceptor::serve_interceptor(ctx, BuiltinHookImpl { ctx: ctx.clone() }),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_zeroflow_write_intent() {
        assert!(touches_zeroflow_path(r#"{"path":".zeroflow/flows/1/README.md"}"#));
        assert!(touches_zeroflow_path(r#"{"command":"echo x > .zeroflow/flows/1/README.md"}"#));
        assert!(!touches_zeroflow_path(r#"{"command":"cat .zeroflow/flows/1/README.md"}"#));
    }
}

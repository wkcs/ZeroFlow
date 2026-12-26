//! ZeroFlow 内置强制安全 Hook 插件：`protect-zeroflow-dir`、`block-native-ask`、`stop-deliverable-guard`。
//!
//! 规则评估完全复用于 `zf_contracts::hook_rules`，保证 ZPF 插件与原生 `zf hook pre-tool` 行为 100% 一致且零误杀。

use std::path::PathBuf;

use zf_contracts::hook_rules::{evaluate_pre_tool, PreToolRuleOptions, PreToolVerdict};
use zf_contracts::zeroflow_hook::{
    interceptor::{self, Interceptor, InterceptorServer},
    types::{HookContext, HookDecision, ToolInvocation},
};
use zpf_sdk::prelude::*;

struct BuiltinHookImpl {
    ctx: HostContext,
}

#[zpf_sdk::async_trait]
impl Interceptor for BuiltinHookImpl {
    async fn before_tool(&self, hctx: HookContext, call: ToolInvocation) -> Result<HookDecision> {
        let ws = if hctx.workspace_root.trim().is_empty() {
            None
        } else {
            Some(PathBuf::from(&hctx.workspace_root))
        };
        let opts = PreToolRuleOptions {
            workspace_root: ws,
            disallow_native_ask: true,
            disallow_native_subagent: false,
            readonly_zeroflow: true,
            protect_secrets: true,
            allow_shell: true,
            zf_bin: None,
            forbidden_write_paths: Vec::new(),
        };
        match evaluate_pre_tool(&call.tool_name, &call.arguments_json, &opts) {
            PreToolVerdict::Allow => Ok(HookDecision::Allow),
            PreToolVerdict::Deny(reason) => Ok(HookDecision::Deny(reason)),
        }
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
                "尚有必填交付件未登记 ({:?}) 且无挂起中的审批单；禁止直接停下提问或退出，请补齐 `zf artifact register` 或发起 `zf_ask`。",
                pending_artifacts
            )));
        }
        Ok(HookDecision::Allow)
    }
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
    fn builtin_hook_rules_no_false_positive() {
        let opts = PreToolRuleOptions::default();
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":".zeroflow/flows/1/README.md","content":"x"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));
        assert_eq!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":"src/main.rs","content":"const DIR: &str = \".zeroflow\";"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );
        assert!(matches!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"echo x > .zeroflow/flows/1/README.md"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));
        assert_eq!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"cat .zeroflow/flows/1/README.md"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );
    }
}

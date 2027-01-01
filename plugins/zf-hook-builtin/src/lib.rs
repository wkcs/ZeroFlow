//! ZeroFlow 内置强制安全 Hook 插件：`protect-zeroflow-dir`、`block-native-ask`。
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

/// 严格依据宿主传入的 `HookContext` 与可选 `zf_bin` 构造内置安全规则选项，禁止硬编码覆盖策略开关。
pub(crate) fn pre_tool_options_from_context(
    hctx: &HookContext,
    zf_bin: Option<String>,
) -> PreToolRuleOptions {
    let workspace_root = if hctx.workspace_root.trim().is_empty() {
        None
    } else {
        Some(PathBuf::from(&hctx.workspace_root))
    };
    PreToolRuleOptions {
        workspace_root,
        disallow_native_ask: true,
        disallow_native_subagent: !hctx.allow_native_subagent,
        readonly_zeroflow: hctx.readonly_zeroflow,
        protect_secrets: hctx.protect_secrets,
        allow_shell: hctx.allow_shell,
        zf_bin,
        forbidden_write_paths: hctx.forbidden_write_paths.clone(),
        ..Default::default()
    }
}

#[zpf_sdk::async_trait]
impl Interceptor for BuiltinHookImpl {
    async fn before_tool(&self, hctx: HookContext, call: ToolInvocation) -> Result<HookDecision> {
        let zf_bin = std::env::var("ZF_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let opts = pre_tool_options_from_context(&hctx, zf_bin);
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
    use zf_contracts::zeroflow_hook::types::SessionKind;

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

    #[test]
    fn plain_chat_allows_native_subagent_while_workflow_respects_policy() {
        let opts_plain = pre_tool_options_from_context(
            &HookContext {
                flow_id: "f-plain".into(),
                node_id: "_orchestrator".into(),
                step_id: None,
                agent_id: "orchestrator".into(),
                runtime_id: "claude-code".into(),
                workspace_root: "/tmp/ws".into(),
                session_kind: SessionKind::PlainChat,
                allow_native_subagent: true,
                readonly_zeroflow: false,
                protect_secrets: false,
                allow_shell: true,
                forbidden_write_paths: Vec::new(),
            },
            None,
        );
        assert_eq!(
            evaluate_pre_tool("Agent", r#"{"prompt":"search codebase"}"#, &opts_plain),
            PreToolVerdict::Allow
        );
        assert_eq!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":".zeroflow/state.json","content":"x"}"#,
                &opts_plain
            ),
            PreToolVerdict::Allow
        );
        // 原生 Ask 依然收口拦截
        assert!(matches!(
            evaluate_pre_tool("AskUserQuestion", r#"{"questions":[]}"#, &opts_plain),
            PreToolVerdict::Deny(_)
        ));

        // Workflow 默认关闭原生 Subagent 且锁死 .zeroflow/、敏感凭证与禁写目录
        let opts_wf_strict = pre_tool_options_from_context(
            &HookContext {
                flow_id: "f-wf".into(),
                node_id: "dev".into(),
                step_id: None,
                agent_id: "dev".into(),
                runtime_id: "claude-code".into(),
                workspace_root: "/tmp/ws".into(),
                session_kind: SessionKind::WorkflowNode,
                allow_native_subagent: false,
                readonly_zeroflow: true,
                protect_secrets: true,
                allow_shell: false,
                forbidden_write_paths: vec!["docs/frozen".into()],
            },
            None,
        );
        assert!(matches!(
            evaluate_pre_tool("Agent", r#"{"prompt":"sub"}"#, &opts_wf_strict),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":".zeroflow/state.json","content":"x"}"#,
                &opts_wf_strict
            ),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool("Read", r#"{"file_path":".env"}"#, &opts_wf_strict),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":"docs/frozen/spec.md","content":"x"}"#,
                &opts_wf_strict
            ),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool("Bash", r#"{"command":"ls -la"}"#, &opts_wf_strict),
            PreToolVerdict::Deny(_)
        ));

        // Workflow 显式放开原生 Subagent 后放行 Agent，但 .zeroflow/ 与禁写目录物理锁依然有效
        let opts_wf_open = pre_tool_options_from_context(
            &HookContext {
                flow_id: "f-wf".into(),
                node_id: "dev".into(),
                step_id: None,
                agent_id: "dev".into(),
                runtime_id: "claude-code".into(),
                workspace_root: "/tmp/ws".into(),
                session_kind: SessionKind::WorkflowNode,
                allow_native_subagent: true,
                readonly_zeroflow: true,
                protect_secrets: true,
                allow_shell: true,
                forbidden_write_paths: vec!["docs/frozen".into()],
            },
            None,
        );
        assert_eq!(
            evaluate_pre_tool("Agent", r#"{"prompt":"sub"}"#, &opts_wf_open),
            PreToolVerdict::Allow
        );
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":".zeroflow/state.json","content":"x"}"#,
                &opts_wf_open
            ),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"path":"docs/frozen/spec.md","content":"x"}"#,
                &opts_wf_open
            ),
            PreToolVerdict::Deny(_)
        ));
        assert_eq!(
            evaluate_pre_tool("Bash", r#"{"command":"ls -la"}"#, &opts_wf_open),
            PreToolVerdict::Allow
        );
    }

    #[test]
    fn allow_shell_false_permits_explicit_zf_bin_and_denies_other_shell() {
        let opts = pre_tool_options_from_context(
            &HookContext {
                flow_id: "f-wf".into(),
                node_id: "_orchestrator".into(),
                step_id: None,
                agent_id: "orchestrator".into(),
                runtime_id: "claude-code".into(),
                workspace_root: "/tmp/ws".into(),
                session_kind: SessionKind::WorkflowNode,
                allow_native_subagent: false,
                readonly_zeroflow: true,
                protect_secrets: true,
                allow_shell: false,
                forbidden_write_paths: Vec::new(),
            },
            Some("/opt/zeroflow/bin/zf".into()),
        );
        assert_eq!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"\"/opt/zeroflow/bin/zf\" status"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );
        assert!(matches!(
            evaluate_pre_tool("Bash", r#"{"command":"echo ok"}"#, &opts),
            PreToolVerdict::Deny(_)
        ));
    }
}

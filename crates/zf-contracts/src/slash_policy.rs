//! `/` 命令作用域隔离（PlainChat vs Workflow）、Steer 拦截判定与 4 级同名优先级裁决。

/// 会话所处的命令作用域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashFlowScope {
    PlainChat,
    Workflow,
}

/// 同名 `/` 命令的 4 级静态优先级（数值越小优先级越高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SlashCommandPriority {
    Builtin = 0,
    Provider = 1,
    SkillOrMcpPrompt = 2,
    Plugin = 3,
}

/// 普通对话（`PlainChat`）下的斜杠命令作用域放行/拦截裁决。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashScopeVerdict {
    Allow,
    RejectWorkflowOnly { command: String },
}

/// 剥离前导 `/` 并转为小写，便于命令名规范化比对。
fn normalize_command_name(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('/')
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// 判断输入文本是否属于可用于拦截 Steer 的斜杠命令。
pub fn is_slash_command_input(text: &str) -> bool {
    extract_slash_command_name(text).is_some()
}

/// 提取前导 `/` 命令名（仅匹配以 ASCII 字母或数字开头且全部由 `[A-Za-z0-9_:-]` 组成的 token）。
pub fn extract_slash_command_name(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    // 禁止 `split_whitespace()`，否则 `/ foo` 会跳过前导空白误匹配到 `foo`。
    let token = rest.split(char::is_whitespace).next().unwrap_or("");
    let mut bytes = token.bytes();
    let first = bytes.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-'))
    {
        return None;
    }
    Some(token.to_string())
}

/// 判断给定命令是否属于指定作用域内的 ZeroFlow 内置控制指令。
pub fn is_builtin_for_scope(command: &str, scope: SlashFlowScope) -> bool {
    let norm = normalize_command_name(command);
    match scope {
        SlashFlowScope::PlainChat => matches!(norm.as_str(), "clear" | "model"),
        SlashFlowScope::Workflow => matches!(
            norm.as_str(),
            "clear" | "model" | "status" | "dispatch" | "recover" | "rework" | "diff"
        ),
    }
}

/// 判定普通对话下输入的命令是否被工作流作用域拦截：
/// `/dispatch`、`/recover`、`/rework` 一律拒绝；`/status`、`/diff` 仅当当前运行时真实声明同名原生命令时放行。
pub fn evaluate_plain_chat_slash_scope(
    text: &str,
    runtime_native_commands: &[String],
) -> SlashScopeVerdict {
    let Some(name) = extract_slash_command_name(text) else {
        return SlashScopeVerdict::Allow;
    };
    let lower = name.to_ascii_lowercase();
    match lower.as_str() {
        "dispatch" | "recover" | "rework" => SlashScopeVerdict::RejectWorkflowOnly {
            command: format!("/{lower}"),
        },
        "status" | "diff" => {
            let declared = runtime_native_commands
                .iter()
                .any(|native| normalize_command_name(native) == lower);
            if declared {
                SlashScopeVerdict::Allow
            } else {
                SlashScopeVerdict::RejectWorkflowOnly {
                    command: format!("/{lower}"),
                }
            }
        }
        _ => SlashScopeVerdict::Allow,
    }
}

/// 将命令来源分类字符串映射为 4 级同名优先级枚举。
pub fn command_priority_rank(category: &str) -> SlashCommandPriority {
    match category.trim().to_ascii_lowercase().as_str() {
        "builtin" => SlashCommandPriority::Builtin,
        "provider" | "runtime" | "native" => SlashCommandPriority::Provider,
        "skill" | "mcp_prompt" | "mcp-prompt" | "mcp" => SlashCommandPriority::SkillOrMcpPrompt,
        _ => SlashCommandPriority::Plugin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_chat_blocks_workflow_commands_unless_runtime_natively_declares_status_or_diff() {
        assert_eq!(
            evaluate_plain_chat_slash_scope("/dispatch", &[]),
            SlashScopeVerdict::RejectWorkflowOnly {
                command: "/dispatch".into()
            }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/rework node1 fix", &["rework".into()]),
            SlashScopeVerdict::RejectWorkflowOnly {
                command: "/rework".into()
            }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/recover", &["recover".into()]),
            SlashScopeVerdict::RejectWorkflowOnly {
                command: "/recover".into()
            }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/status", &[]),
            SlashScopeVerdict::RejectWorkflowOnly {
                command: "/status".into()
            }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/status", &["status".into()]),
            SlashScopeVerdict::Allow
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/diff", &["/diff".into()]),
            SlashScopeVerdict::Allow
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/clear", &[]),
            SlashScopeVerdict::Allow
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("普通消息", &[]),
            SlashScopeVerdict::Allow
        );
    }

    #[test]
    fn builtin_scope_and_priority_order_are_strict() {
        assert!(is_builtin_for_scope("/clear", SlashFlowScope::PlainChat));
        assert!(is_builtin_for_scope("model", SlashFlowScope::PlainChat));
        assert!(!is_builtin_for_scope("/dispatch", SlashFlowScope::PlainChat));
        assert!(!is_builtin_for_scope("/status", SlashFlowScope::PlainChat));
        assert!(is_builtin_for_scope("/dispatch", SlashFlowScope::Workflow));
        assert!(is_builtin_for_scope("/diff", SlashFlowScope::Workflow));
        assert!(command_priority_rank("builtin") < command_priority_rank("provider"));
        assert!(command_priority_rank("provider") < command_priority_rank("mcp_prompt"));
        assert!(command_priority_rank("mcp_prompt") == command_priority_rank("skill"));
        assert!(command_priority_rank("skill") < command_priority_rank("plugin"));
    }

    #[test]
    fn detects_slash_commands_for_steer_guard_and_excludes_paths() {
        assert!(is_slash_command_input("/compact focus on bugs"));
        assert!(is_slash_command_input("   /review"));
        assert!(!is_slash_command_input("/ path with space"));
        assert!(!is_slash_command_input("请帮我看看 /api/v1"));
        assert!(!is_slash_command_input("/usr/bin"));
        assert!(!is_slash_command_input("/foo/bar arg"));
        assert!(!is_slash_command_input("/"));
        assert!(!is_slash_command_input("/-flag"));
        assert_eq!(
            extract_slash_command_name("  /mcp__gh__pr:list --open"),
            Some("mcp__gh__pr:list".into())
        );
        assert_eq!(extract_slash_command_name("/usr/bin/env"), None);
    }
}

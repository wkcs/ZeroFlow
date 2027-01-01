//! 资产插件命名空间工具模块（类 Claude Code `<plugin_id>:<local_id>` 隔离规范）。

use crate::plan::is_valid_slug;

/// 插件命名空间分隔符（用于隔离不同资产插件中的 Agent、Workflow、Skill 与 MCP）。
pub const NAMESPACE_SEP: char = ':';

/// 校验合法的标识：支持裸 `<slug>` 或带单个命名空间前缀的 `<plugin_id>:<local_id>`。
pub fn is_valid_namespaced_id(s: &str) -> bool {
    let trimmed = s.trim();
    if let Some((ns, local)) = trimmed.split_once(NAMESPACE_SEP) {
        if local.contains(NAMESPACE_SEP) {
            return false;
        }
        is_valid_slug(ns) && is_valid_slug(local)
    } else {
        is_valid_slug(trimmed)
    }
}

/// 拆分命名空间标识：
/// - `"feature-delivery:developer"` -> `(Some("feature-delivery"), "developer")`
/// - `"developer"` -> `(None, "developer")`
pub fn split_namespaced_id(s: &str) -> (Option<&str>, &str) {
    let trimmed = s.trim();
    if let Some((ns, local)) = trimmed.split_once(NAMESPACE_SEP) {
        if !ns.is_empty() && !local.is_empty() && !local.contains(NAMESPACE_SEP) {
            return (Some(ns), local);
        }
    }
    (None, trimmed)
}

/// 为本地资产 ID 附加插件命名空间前缀（若已含命名空间则原样返回）。
pub fn qualify_id(plugin_id: &str, local_id: &str) -> String {
    let clean_local = local_id.trim();
    if clean_local.contains(NAMESPACE_SEP) {
        return clean_local.to_string();
    }
    format!("{}{NAMESPACE_SEP}{clean_local}", plugin_id.trim())
}

/// ZeroFlow Core 唯一内置的极简 UI 交互 MCP ID。
pub const CORE_UI_MCP_ID: &str = "zeroflow-ui";

/// ZeroFlow Core 内置的动态插件受控工具聚合 MCP ID。
pub const CORE_PLUGINS_MCP_ID: &str = "zeroflow-plugins";

/// 判断 Agent 引用是否指向 ZeroFlow Core 内置基础角色。
pub fn is_core_agent_ref(raw: &str) -> bool {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.contains(NAMESPACE_SEP) && !trimmed.contains('/') {
        return false;
    }
    let no_prefix = trimmed
        .strip_prefix("zf.core/")
        .or_else(|| trimmed.strip_prefix("zf.builtin/"))
        .unwrap_or(&trimmed);
    let last_seg = no_prefix.rsplit('/').next().unwrap_or(no_prefix);
    let bare = last_seg.strip_suffix(".md").unwrap_or(last_seg);
    matches!(
        bare,
        "orchestrator" | "sub-orchestrator" | "worker" | "studio-copilot"
    )
}

/// 判断 Skill ID 是否为 ZeroFlow Core 内置协议技能。
pub fn is_core_skill_id(id: &str) -> bool {
    matches!(
        id.trim(),
        "zf-chat" | "zf-core" | "zf-orchestrator" | "zf-plugin-creator" | "zf-workflow-studio"
    )
}

/// 判断 MCP ID 是否为 ZeroFlow Core 内置协议服务（识别 `zeroflow-ui`、`zeroflow-plugins` 并兼容历史 `zeroflow-core`）。
pub fn is_core_mcp_id(id: &str) -> bool {
    matches!(
        id.trim(),
        CORE_UI_MCP_ID | CORE_PLUGINS_MCP_ID | "zeroflow-core"
    )
}

/// 将插件内引用的 Agent 标识规范化为命名空间引用：
/// - Core 内置角色（`zf.core/orchestrator`、`worker` 等）保持不变；
/// - 已带命名空间前缀（`other:agent`）保持不变；
/// - 其余（如 `agents/developer.md`、`developer`）转为 `<plugin_id>:<local_id>`。
pub fn qualify_plugin_agent_ref(plugin_id: &str, raw_ref: &str) -> String {
    let trimmed = raw_ref.trim().replace('\\', "/");
    if trimmed.is_empty() || is_core_agent_ref(&trimmed) {
        return trimmed;
    }
    if trimmed.contains(NAMESPACE_SEP) && !trimmed.contains('/') {
        return trimmed.strip_suffix(".md").unwrap_or(&trimmed).to_string();
    }
    let last_seg = trimmed.rsplit('/').next().unwrap_or(&trimmed);
    let local = last_seg.strip_suffix(".md").unwrap_or(last_seg);
    qualify_id(plugin_id, local)
}

/// 将 MCP ID 转为运行时 `mcp.json` 与权限规则安全键名（把 `:` 替换为 `__`，避免 CLI 解析冲突）。
pub fn sanitize_mcp_runtime_key(id: &str) -> String {
    id.trim().replace(NAMESPACE_SEP, "__")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaced_id_validation_and_split() {
        assert!(is_valid_namespaced_id("developer"));
        assert!(is_valid_namespaced_id("feature-delivery:developer"));
        assert!(!is_valid_namespaced_id("a:b:c"));
        assert!(!is_valid_namespaced_id(":developer"));
        assert!(!is_valid_namespaced_id("plugin:"));
        assert!(!is_valid_namespaced_id("Plugin:Dev"));

        assert_eq!(
            split_namespaced_id("feature-delivery:developer"),
            (Some("feature-delivery"), "developer")
        );
        assert_eq!(split_namespaced_id("developer"), (None, "developer"));
        assert_eq!(
            qualify_id("feature-delivery", "developer"),
            "feature-delivery:developer"
        );
        assert_eq!(
            qualify_id("feature-delivery", "other:agent"),
            "other:agent"
        );
    }

    #[test]
    fn core_refs_and_runtime_key_sanitization() {
        assert!(is_core_agent_ref("zf.core/orchestrator"));
        assert!(is_core_agent_ref("builtins/agents/worker.md"));
        assert!(is_core_agent_ref("sub-orchestrator"));
        assert!(!is_core_agent_ref("feature-delivery:developer"));
        assert!(!is_core_agent_ref("agents/developer.md"));

        assert!(is_core_skill_id("zf-chat"));
        assert!(is_core_skill_id("zf-core"));
        assert!(is_core_skill_id("zf-orchestrator"));
        assert!(is_core_skill_id("zf-plugin-creator"));
        assert!(is_core_skill_id("zf-workflow-studio"));
        assert!(!is_core_skill_id("sp-brainstorming"));

        assert!(is_core_mcp_id("zeroflow-ui"));
        assert!(is_core_mcp_id("zeroflow-core"));
        assert!(!is_core_mcp_id("my-plugin:docs"));

        assert_eq!(
            qualify_plugin_agent_ref("feature-delivery", "zf.core/orchestrator"),
            "zf.core/orchestrator"
        );
        assert_eq!(
            qualify_plugin_agent_ref("feature-delivery", "agents/developer.md"),
            "feature-delivery:developer"
        );
        assert_eq!(
            qualify_plugin_agent_ref("feature-delivery", "hotfix-triage:debugger"),
            "hotfix-triage:debugger"
        );
        assert_eq!(
            sanitize_mcp_runtime_key("feature-delivery:docs-mcp"),
            "feature-delivery__docs-mcp"
        );
        assert_eq!(sanitize_mcp_runtime_key("zeroflow-ui"), "zeroflow-ui");
    }

    #[test]
    fn core_plugins_mcp_id_recognized_and_not_whitelisted_as_ui_mcp() {
        assert_eq!(CORE_PLUGINS_MCP_ID, "zeroflow-plugins");
        assert!(is_core_mcp_id("zeroflow-plugins"));
        assert!(is_core_mcp_id(CORE_PLUGINS_MCP_ID));
        assert!(
            !crate::hook_rules::is_zeroflow_ui_mcp_tool("mcp__zeroflow-plugins__foo__bar"),
            "安全红线：zeroflow-plugins 工具绝不可被列入 zeroflow-ui 白名单"
        );
        assert!(
            !crate::hook_rules::is_zeroflow_ui_mcp_tool("mcp__zeroflow_plugins__foo__bar"),
            "安全红线：zeroflow_plugins 工具绝不可被列入 zeroflow-ui 白名单"
        );
    }
}

//! ZeroFlow 动态扩展点中心（`ExtensionHub`）：
//! 统一管理实现 `zeroflow:extension@1.0.0`（`zeroflow.extension/extension@^1.0`）的活跃插件所声明的 5 大动态扩展点：
//! 1. **Tool**（命名空间化 `<plugin_slug>__<tool_name>`，防命名碰撞与保留名劫持）
//! 2. **Slash Command**（规范化小写 `/cmd`）
//! 3. **Hook**（仅限 8 个声明式扩展点，按 `(priority, plugin_name)` 升序调度）
//! 4. **Workflow Node**（强制 `plugin:` 前缀防内置节点碰撞）
//! 5. **Settings Schema**（JSON Schema 文本校验与索引，供配置表单渲染与 `x-secret` 提取）

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;

use serde::{Deserialize, Serialize};
use zf_contracts::zeroflow_extension::extension::ExtensionManifest;

/// 允许插件订阅的 8 个声明式生命周期钩子扩展点。
pub const DECLARED_HOOK_POINTS: &[&str] = &[
    "prompt:transform",
    "node:before",
    "node:after",
    "tool:before",
    "tool:after",
    "approval:before",
    "flow:completed",
    "flow:failed",
];

/// 宿主保留工具名（禁止插件声明或冒充）。
pub const RESERVED_TOOL_NAMES: &[&str] = &["zf_ask", "zf_review_request", "zf_permission_request"];

/// 宿主受控 UI MCP 工具前缀（禁止插件声明或冒充）。
pub const RESERVED_UI_MCP_PREFIX: &str = "mcp__zeroflow-ui__";

/// 宿主受控插件聚合 MCP 工具前缀（禁止插件声明或冒充）。
pub const RESERVED_PLUGIN_MCP_PREFIX: &str = "mcp__zeroflow-plugins__";

/// 单个插件允许注册的最大工具数量。
pub const MAX_TOOLS_PER_PLUGIN: usize = 64;

/// 单个插件允许注册的最大斜杠命令数量。
pub const MAX_COMMANDS_PER_PLUGIN: usize = 32;

/// 单个插件允许注册的最大钩子数量。
pub const MAX_HOOKS_PER_PLUGIN: usize = 32;

/// 单个插件允许注册的最大工作流节点数量。
pub const MAX_WORKFLOW_NODES_PER_PLUGIN: usize = 32;

/// 单个插件配置 JSON Schema 允许的最大字节长度（128 KiB）。
pub const MAX_SETTINGS_SCHEMA_BYTES: usize = 128 * 1024;

/// 单次 `register_manifest` 最多保留的非致命告警条数（防恶意超大清单撑爆内存）。
const MAX_WARNINGS_PER_MANIFEST: usize = 64;

/// 单类扩展清单允许扫描的最大原始条目倍率（超出后直接截断并记录告警，避免 O(N) DoS）。
const MAX_RAW_MANIFEST_SCAN_MULTIPLIER: usize = 4;

/// 插件自定义工作流节点类型强制前缀（防止与内置节点碰撞）。
pub const WORKFLOW_NODE_PREFIX: &str = "plugin:";

/// 已索引的插件自定义工具描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedTool {
    pub qualified_name: String,
    pub plugin_name: String,
    pub plugin_slug: String,
    pub raw_name: String,
    pub description: String,
    pub input_schema_json: String,
}

/// 已索引的插件斜杠命令描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedCommand {
    pub command: String,
    pub plugin_name: String,
    pub description: String,
    pub argument_hint: Option<String>,
}

/// 已索引的插件生命周期钩子描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedHook {
    pub point: String,
    pub priority: i32,
    pub plugin_name: String,
}

/// 已索引的插件自定义工作流节点描述。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexedWorkflowNode {
    pub node_type: String,
    pub plugin_name: String,
    pub display_name: String,
    pub description: String,
    pub input_schema_json: String,
    pub output_schema_json: String,
}

/// 单个插件已索引的全部 5 类扩展贡献快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginExtensionSnapshot {
    pub plugin_name: String,
    pub tools: Vec<IndexedTool>,
    pub commands: Vec<IndexedCommand>,
    pub hooks: Vec<IndexedHook>,
    pub workflow_nodes: Vec<IndexedWorkflowNode>,
    pub settings_schema_json: Option<String>,
}

/// `tool:before` 多插件决策聚合结果（严格优先级：`Deny > RequireApproval > Rewrite > Allow`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolBeforeDecision {
    Allow,
    Rewrite(String),
    RequireApproval(String),
    Deny(String),
}

/// `approval:before` 多插件决策聚合结果（严格优先级：`Deny > RequireApproval > NoObjection`；
/// 严禁包含自动批准/放行变体）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApprovalBeforeDecision {
    NoObjection,
    RequireApproval(String),
    Deny(String),
}

/// 将插件逻辑名规范化为工具命名空间前缀：
/// 将非 `[a-zA-Z0-9]` 字符转为 `_`，合并连续 `_`，去除首尾 `_`，统一小写；为空时回退 `"plugin"`。
pub fn plugin_slug(plugin_name: &str) -> String {
    let mut out = String::with_capacity(plugin_name.len());
    let mut prev_underscore = false;
    for ch in plugin_name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "plugin".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 大小写不敏感地检查工具标识是否命中宿主保留名或受控 MCP 前缀。
fn is_reserved_tool_identifier(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if RESERVED_TOOL_NAMES
        .iter()
        .any(|reserved| lower == reserved.to_ascii_lowercase())
    {
        return true;
    }
    if lower.starts_with(&RESERVED_UI_MCP_PREFIX.to_ascii_lowercase()) {
        return true;
    }
    if lower.starts_with(&RESERVED_PLUGIN_MCP_PREFIX.to_ascii_lowercase()) {
        return true;
    }
    false
}

/// 校验并规范化插件声明的原始工具名：
/// - 非空、首尾无空白、无控制字符；
/// - 禁止命中宿主保留名与受控 MCP 前缀（大小写不敏感）；
/// - 禁止包含 `__`（双下划线防命名空间歧义）；
/// - 仅允许 ASCII `[a-zA-Z0-9_.-]`。
pub fn normalize_tool_name(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
        return Err("工具名不能为空、包含首尾空白或控制字符".into());
    }
    if is_reserved_tool_identifier(raw) {
        return Err(format!("工具名 `{raw}` 命中宿主保留名或受控 MCP 前缀"));
    }
    if raw.contains("__") {
        return Err(format!("工具名 `{raw}` 禁止包含双下划线 `__`"));
    }
    if !raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(format!(
            "工具名 `{raw}` 包含非法字符（仅允许 ASCII [a-zA-Z0-9_.-]）"
        ));
    }
    Ok(raw.to_string())
}

/// 校验并规范化插件声明的斜杠命令：
/// 去除单层前导 `/` 后非空、无空白、无控制字符、仅允许 `[a-zA-Z0-9_-]`，统一输出小写 `/cmd`。
pub fn normalize_command_name(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || raw.chars().any(char::is_whitespace)
    {
        return Err("斜杠命令不能为空或包含空白与控制字符".into());
    }
    let cleaned = raw.strip_prefix('/').unwrap_or(raw);
    if cleaned.is_empty() {
        return Err("斜杠命令去除前导 `/` 后不能为空".into());
    }
    if !cleaned
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    {
        return Err(format!(
            "斜杠命令 `{raw}` 包含非法字符（仅允许前导 `/` 与 ASCII [a-zA-Z0-9_-]）"
        ));
    }
    Ok(format!("/{}", cleaned.to_ascii_lowercase()))
}

/// 校验插件声明的工作流节点类型：
/// 必须以 `plugin:` 开头，后缀非空且仅允许 ASCII `[a-zA-Z0-9_.:-]`（无空白与控制字符）。
pub fn validate_workflow_node_type(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty()
        || raw.chars().any(char::is_control)
        || raw.chars().any(char::is_whitespace)
    {
        return Err("工作流节点类型不能为空或包含空白与控制字符".into());
    }
    let Some(suffix) = raw.strip_prefix(WORKFLOW_NODE_PREFIX) else {
        return Err(format!(
            "工作流节点类型 `{raw}` 必须以 `{WORKFLOW_NODE_PREFIX}` 开头"
        ));
    };
    if suffix.is_empty() {
        return Err(format!(
            "工作流节点类型 `{raw}` 在 `{WORKFLOW_NODE_PREFIX}` 后缺少具体标识"
        ));
    }
    if !suffix
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
    {
        return Err(format!(
            "工作流节点类型 `{raw}` 包含非法字符（后缀仅允许 ASCII [a-zA-Z0-9_.:-]）"
        ));
    }
    Ok(raw.to_string())
}

/// 判断钩子扩展点是否属于 8 个已声明扩展点之一。
pub fn is_declared_hook_point(point: &str) -> bool {
    DECLARED_HOOK_POINTS.contains(&point)
}

/// 校验 JSON Schema 文本必须是非空合法 JSON 对象，并可选约束最大字节数。
fn validate_json_object_schema(
    raw: &str,
    max_bytes: Option<usize>,
    label: &str,
) -> std::result::Result<(), String> {
    if let Some(limit) = max_bytes {
        if raw.len() > limit {
            return Err(format!(
                "{label} 大小（{} 字节）超过上限（最大 {limit} 字节）",
                raw.len()
            ));
        }
    }
    if raw.trim().is_empty() {
        return Err(format!("{label} 不能为空"));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("{label} 不是合法 JSON: {e}"))?;
    if !parsed.is_object() {
        return Err(format!("{label} 必须是 JSON 对象"));
    }
    Ok(())
}

#[derive(Default)]
struct ExtensionIndex {
    /// `plugin_slug -> owner plugin_name`（仅由成功注册至少 1 个工具的插件占用）
    slug_owners: BTreeMap<String, String>,
    /// `qualified_name -> IndexedTool`
    tools_by_name: BTreeMap<String, IndexedTool>,
    /// `normalized /cmd -> IndexedCommand`
    commands_by_name: BTreeMap<String, IndexedCommand>,
    /// `point -> Vec<IndexedHook>`（始终按 `(priority, plugin_name)` 升序维护）
    hooks_by_point: BTreeMap<String, Vec<IndexedHook>>,
    /// `node_type -> IndexedWorkflowNode`
    workflow_nodes_by_type: BTreeMap<String, IndexedWorkflowNode>,
    /// `plugin_name -> settings_schema_json`
    settings_schemas: BTreeMap<String, String>,
}

impl ExtensionIndex {
    fn unregister_plugin(&mut self, plugin_name: &str) {
        self.slug_owners.retain(|_, owner| owner != plugin_name);
        self.tools_by_name
            .retain(|_, tool| tool.plugin_name != plugin_name);
        self.commands_by_name
            .retain(|_, cmd| cmd.plugin_name != plugin_name);
        for hooks in self.hooks_by_point.values_mut() {
            hooks.retain(|h| h.plugin_name != plugin_name);
        }
        self.hooks_by_point.retain(|_, hooks| !hooks.is_empty());
        self.workflow_nodes_by_type
            .retain(|_, node| node.plugin_name != plugin_name);
        self.settings_schemas.remove(plugin_name);
    }

    fn snapshot_plugin(&self, plugin_name: &str) -> Option<PluginExtensionSnapshot> {
        let tools: Vec<IndexedTool> = self
            .tools_by_name
            .values()
            .filter(|t| t.plugin_name == plugin_name)
            .cloned()
            .collect();
        let commands: Vec<IndexedCommand> = self
            .commands_by_name
            .values()
            .filter(|c| c.plugin_name == plugin_name)
            .cloned()
            .collect();
        let mut hooks: Vec<IndexedHook> = self
            .hooks_by_point
            .values()
            .flat_map(|list| list.iter().filter(|h| h.plugin_name == plugin_name).cloned())
            .collect();
        hooks.sort_by(|a, b| {
            a.point
                .cmp(&b.point)
                .then_with(|| a.priority.cmp(&b.priority))
        });
        let workflow_nodes: Vec<IndexedWorkflowNode> = self
            .workflow_nodes_by_type
            .values()
            .filter(|n| n.plugin_name == plugin_name)
            .cloned()
            .collect();
        let settings_schema_json = self.settings_schemas.get(plugin_name).cloned();

        if tools.is_empty()
            && commands.is_empty()
            && hooks.is_empty()
            && workflow_nodes.is_empty()
            && settings_schema_json.is_none()
        {
            return None;
        }

        Some(PluginExtensionSnapshot {
            plugin_name: plugin_name.to_string(),
            tools,
            commands,
            hooks,
            workflow_nodes,
            settings_schema_json,
        })
    }
}

/// 宿主 5 大动态扩展点内存索引（仅使用短临界区同步 `RwLock`，严禁持锁跨 `.await`）。
#[derive(Default)]
pub struct ExtensionHub {
    index: RwLock<ExtensionIndex>,
}

impl ExtensionHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// 幂等注册单个插件的 5 类扩展清单：
    /// 先清空该插件的旧索引再写入新条目（防止热升级残留幽灵条目），返回非致命告警列表。
    pub fn register_manifest(&self, plugin_name: &str, manifest: ExtensionManifest) -> Vec<String> {
        let mut warnings = Vec::new();
        let mut suppressed_warnings = 0usize;
        let mut push_warning = |msg: String| {
            if warnings.len() < MAX_WARNINGS_PER_MANIFEST {
                warnings.push(msg);
            } else {
                suppressed_warnings += 1;
            }
        };

        if plugin_name.trim().is_empty() {
            push_warning("拒绝注册扩展清单：插件名不能为空".to_string());
            return warnings;
        }

        let mut idx = self.index.write().unwrap_or_else(|p| p.into_inner());
        idx.unregister_plugin(plugin_name);

        // 1. 注册 Tools（带 plugin_slug 防碰撞、单插件配额与原始扫描防御上限）
        if !manifest.tools.is_empty() {
            let slug = plugin_slug(plugin_name);
            if let Some(existing_owner) = idx.slug_owners.get(&slug) {
                if existing_owner != plugin_name {
                    push_warning(format!(
                        "插件 `{plugin_name}` 的工具命名空间前缀 `{slug}` 已被插件 `{existing_owner}` 占用，已拒收其全部 {} 个工具",
                        manifest.tools.len()
                    ));
                }
            } else {
                let raw_limit = MAX_TOOLS_PER_PLUGIN * MAX_RAW_MANIFEST_SCAN_MULTIPLIER;
                let total_tools = manifest.tools.len();
                let mut accepted_tools = 0usize;
                for (scanned, tool) in manifest.tools.into_iter().enumerate() {
                    if scanned >= raw_limit {
                        push_warning(format!(
                            "插件 `{plugin_name}` 声明的原始工具条目数（{total_tools}）超过安全扫描上限（{raw_limit}），其余已截断忽略"
                        ));
                        break;
                    }
                    if accepted_tools >= MAX_TOOLS_PER_PLUGIN {
                        push_warning(format!(
                            "插件 `{plugin_name}` 声明的工具数量超过上限（最多 {MAX_TOOLS_PER_PLUGIN} 个），其余已忽略"
                        ));
                        break;
                    }
                    let raw_name = match normalize_tool_name(&tool.name) {
                        Ok(n) => n,
                        Err(reason) => {
                            push_warning(format!("插件 `{plugin_name}` 拒收工具: {reason}"));
                            continue;
                        }
                    };
                    let qualified_name = format!("{slug}__{raw_name}");
                    if is_reserved_tool_identifier(&qualified_name) {
                        push_warning(format!(
                            "插件 `{plugin_name}` 规范化工具名 `{qualified_name}` 命中宿主保留名或受控 MCP 前缀，已拒收"
                        ));
                        continue;
                    }
                    if let Err(reason) = validate_json_object_schema(
                        &tool.input_schema_json,
                        Some(MAX_SETTINGS_SCHEMA_BYTES),
                        &format!("工具 `{raw_name}` 的 input_schema_json"),
                    ) {
                        push_warning(format!("插件 `{plugin_name}` 拒收工具: {reason}"));
                        continue;
                    }
                    if let Some(conflict) = idx.tools_by_name.get(&qualified_name) {
                        push_warning(format!(
                            "插件 `{plugin_name}` 工具 `{qualified_name}` 与已注册工具（归属 `{}`）冲突，已拒收",
                            conflict.plugin_name
                        ));
                        continue;
                    }
                    idx.tools_by_name.insert(
                        qualified_name.clone(),
                        IndexedTool {
                            qualified_name,
                            plugin_name: plugin_name.to_string(),
                            plugin_slug: slug.clone(),
                            raw_name,
                            description: tool.description,
                            input_schema_json: tool.input_schema_json,
                        },
                    );
                    accepted_tools += 1;
                }
                if accepted_tools > 0 {
                    idx.slug_owners.insert(slug, plugin_name.to_string());
                }
            }
        }

        // 2. 注册 Slash Commands（规范化小写 `/cmd`，冲突拒收，带原始扫描防御上限）
        let raw_cmd_limit = MAX_COMMANDS_PER_PLUGIN * MAX_RAW_MANIFEST_SCAN_MULTIPLIER;
        let total_commands = manifest.commands.len();
        let mut accepted_commands = 0usize;
        for (scanned, cmd) in manifest.commands.into_iter().enumerate() {
            if scanned >= raw_cmd_limit {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的原始斜杠命令条目数（{total_commands}）超过安全扫描上限（{raw_cmd_limit}），其余已截断忽略"
                ));
                break;
            }
            if accepted_commands >= MAX_COMMANDS_PER_PLUGIN {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的斜杠命令数量超过上限（最多 {MAX_COMMANDS_PER_PLUGIN} 个），其余已忽略"
                ));
                break;
            }
            let normalized = match normalize_command_name(&cmd.name) {
                Ok(c) => c,
                Err(reason) => {
                    push_warning(format!("插件 `{plugin_name}` 拒收斜杠命令: {reason}"));
                    continue;
                }
            };
            if let Some(conflict) = idx.commands_by_name.get(&normalized) {
                push_warning(format!(
                    "插件 `{plugin_name}` 斜杠命令 `{normalized}` 与已注册命令（归属 `{}`）冲突，已拒收",
                    conflict.plugin_name
                ));
                continue;
            }
            idx.commands_by_name.insert(
                normalized.clone(),
                IndexedCommand {
                    command: normalized,
                    plugin_name: plugin_name.to_string(),
                    description: cmd.description,
                    argument_hint: cmd.argument_hint,
                },
            );
            accepted_commands += 1;
        }

        // 3. 注册 Hooks（仅限 8 个已声明扩展点，去重同插件重复点并按 `(priority, plugin_name)` 升序维护）
        let raw_hook_limit = MAX_HOOKS_PER_PLUGIN * MAX_RAW_MANIFEST_SCAN_MULTIPLIER;
        let total_hooks = manifest.hooks.len();
        let mut accepted_hooks = 0usize;
        let mut seen_hook_points = BTreeSet::new();
        for (scanned, hook) in manifest.hooks.into_iter().enumerate() {
            if scanned >= raw_hook_limit {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的原始钩子条目数（{total_hooks}）超过安全扫描上限（{raw_hook_limit}），其余已截断忽略"
                ));
                break;
            }
            if accepted_hooks >= MAX_HOOKS_PER_PLUGIN {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的钩子数量超过上限（最多 {MAX_HOOKS_PER_PLUGIN} 个），其余已忽略"
                ));
                break;
            }
            if !is_declared_hook_point(&hook.point) {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明了未在宿主注册的未知钩子点 `{}`，已拒收",
                    hook.point
                ));
                continue;
            }
            if !seen_hook_points.insert(hook.point.clone()) {
                push_warning(format!(
                    "插件 `{plugin_name}` 重复注册同一钩子点 `{}`，已忽略重复项",
                    hook.point
                ));
                continue;
            }
            let list = idx.hooks_by_point.entry(hook.point.clone()).or_default();
            list.push(IndexedHook {
                point: hook.point,
                priority: hook.priority,
                plugin_name: plugin_name.to_string(),
            });
            list.sort_by(|a, b| {
                a.priority
                    .cmp(&b.priority)
                    .then_with(|| a.plugin_name.cmp(&b.plugin_name))
            });
            accepted_hooks += 1;
        }

        // 4. 注册 Workflow Nodes（强制 `plugin:` 前缀与输入/输出 JSON Schema 校验及大小上限）
        let raw_node_limit = MAX_WORKFLOW_NODES_PER_PLUGIN * MAX_RAW_MANIFEST_SCAN_MULTIPLIER;
        let total_nodes = manifest.workflow_nodes.len();
        let mut accepted_nodes = 0usize;
        for (scanned, node) in manifest.workflow_nodes.into_iter().enumerate() {
            if scanned >= raw_node_limit {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的原始工作流节点条目数（{total_nodes}）超过安全扫描上限（{raw_node_limit}），其余已截断忽略"
                ));
                break;
            }
            if accepted_nodes >= MAX_WORKFLOW_NODES_PER_PLUGIN {
                push_warning(format!(
                    "插件 `{plugin_name}` 声明的工作流节点数量超过上限（最多 {MAX_WORKFLOW_NODES_PER_PLUGIN} 个），其余已忽略"
                ));
                break;
            }
            let node_type = match validate_workflow_node_type(&node.node_type) {
                Ok(nt) => nt,
                Err(reason) => {
                    push_warning(format!("插件 `{plugin_name}` 拒收工作流节点: {reason}"));
                    continue;
                }
            };
            if let Err(reason) = validate_json_object_schema(
                &node.input_schema_json,
                Some(MAX_SETTINGS_SCHEMA_BYTES),
                &format!("工作流节点 `{node_type}` 的 input_schema_json"),
            ) {
                push_warning(format!("插件 `{plugin_name}` 拒收工作流节点: {reason}"));
                continue;
            }
            if let Err(reason) = validate_json_object_schema(
                &node.output_schema_json,
                Some(MAX_SETTINGS_SCHEMA_BYTES),
                &format!("工作流节点 `{node_type}` 的 output_schema_json"),
            ) {
                push_warning(format!("插件 `{plugin_name}` 拒收工作流节点: {reason}"));
                continue;
            }
            if let Some(conflict) = idx.workflow_nodes_by_type.get(&node_type) {
                push_warning(format!(
                    "插件 `{plugin_name}` 工作流节点 `{node_type}` 与已注册节点（归属 `{}`）冲突，已拒收",
                    conflict.plugin_name
                ));
                continue;
            }
            idx.workflow_nodes_by_type.insert(
                node_type.clone(),
                IndexedWorkflowNode {
                    node_type,
                    plugin_name: plugin_name.to_string(),
                    display_name: node.display_name,
                    description: node.description,
                    input_schema_json: node.input_schema_json,
                    output_schema_json: node.output_schema_json,
                },
            );
            accepted_nodes += 1;
        }

        // 5. 注册 Settings Schema（<= 128 KiB 且必须是合法 JSON 对象）
        if let Some(raw_schema) = manifest.settings_schema_json {
            match validate_json_object_schema(
                &raw_schema,
                Some(MAX_SETTINGS_SCHEMA_BYTES),
                "settings_schema_json",
            ) {
                Ok(()) => {
                    idx.settings_schemas
                        .insert(plugin_name.to_string(), raw_schema);
                }
                Err(reason) => {
                    push_warning(format!(
                        "插件 `{plugin_name}` 忽略非法配置 Schema: {reason}"
                    ));
                }
            }
        }

        if suppressed_warnings > 0 {
            warnings.push(format!(
                "插件 `{plugin_name}` 其余 {suppressed_warnings} 条扩展清单告警已折叠省略"
            ));
        }

        warnings
    }

    /// 清除指定插件的全部 5 类扩展索引与 `plugin_slug` 归属。
    pub fn unregister_plugin(&self, plugin_name: &str) {
        self.index
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .unregister_plugin(plugin_name);
    }

    /// 按 `qualified_name` 升序列出全部已索引插件工具。
    pub fn list_tools(&self) -> Vec<IndexedTool> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .tools_by_name
            .values()
            .cloned()
            .collect()
    }

    /// 按规范化工具全名 `<plugin_slug>__<tool_name>` 查询单个工具。
    pub fn get_tool(&self, qualified_name: &str) -> Option<IndexedTool> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .tools_by_name
            .get(qualified_name)
            .cloned()
    }

    /// 按规范化 `/cmd` 升序列出全部已索引斜杠命令。
    pub fn list_commands(&self) -> Vec<IndexedCommand> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .commands_by_name
            .values()
            .cloned()
            .collect()
    }

    /// 查询单个斜杠命令（支持带或不带前导 `/`、大小写不敏感匹配）。
    pub fn get_command(&self, command: &str) -> Option<IndexedCommand> {
        let normalized = normalize_command_name(command.trim()).ok()?;
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .commands_by_name
            .get(&normalized)
            .cloned()
    }

    /// 按 `(priority, plugin_name)` 升序列出订阅指定钩子点的全部插件。
    pub fn list_hooks(&self, point: &str) -> Vec<IndexedHook> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .hooks_by_point
            .get(point)
            .cloned()
            .unwrap_or_default()
    }

    /// 按 `node_type` 升序列出全部已索引工作流节点。
    pub fn list_workflow_nodes(&self) -> Vec<IndexedWorkflowNode> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .workflow_nodes_by_type
            .values()
            .cloned()
            .collect()
    }

    /// 按 `node_type` 查询单个工作流节点。
    pub fn get_workflow_node(&self, node_type: &str) -> Option<IndexedWorkflowNode> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .workflow_nodes_by_type
            .get(node_type)
            .cloned()
    }

    /// 获取单个插件已通过校验的配置 JSON Schema 原文。
    pub fn get_settings_schema(&self, plugin_name: &str) -> Option<String> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .settings_schemas
            .get(plugin_name)
            .cloned()
    }

    /// 返回指定插件的扩展快照（存在任意已注册条目或 Schema 时返回 `Some`，否则 `None`）。
    pub fn snapshot_plugin(&self, plugin_name: &str) -> Option<PluginExtensionSnapshot> {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .snapshot_plugin(plugin_name)
    }

    /// 按 `plugin_name` 升序返回全部拥有扩展贡献的插件快照。
    pub fn list_snapshots(&self) -> Vec<PluginExtensionSnapshot> {
        let idx = self.index.read().unwrap_or_else(|p| p.into_inner());
        let mut names = BTreeSet::new();
        for tool in idx.tools_by_name.values() {
            names.insert(tool.plugin_name.as_str());
        }
        for cmd in idx.commands_by_name.values() {
            names.insert(cmd.plugin_name.as_str());
        }
        for list in idx.hooks_by_point.values() {
            for hook in list {
                names.insert(hook.plugin_name.as_str());
            }
        }
        for node in idx.workflow_nodes_by_type.values() {
            names.insert(node.plugin_name.as_str());
        }
        for name in idx.settings_schemas.keys() {
            names.insert(name.as_str());
        }
        names
            .into_iter()
            .filter_map(|name| idx.snapshot_plugin(name))
            .collect()
    }

    /// 返回当前已索引的工具总数。
    pub fn tool_count(&self) -> usize {
        self.index
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .tools_by_name
            .len()
    }
}

enum ParsedToolBefore {
    Allow,
    Rewrite(String),
    RequireApproval(String),
    Deny(String),
}

fn parse_tool_before_response(plugin_name: &str, raw: &str) -> ParsedToolBefore {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedToolBefore::Allow;
    }
    let val: serde_json::Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(err) => {
            return ParsedToolBefore::RequireApproval(format!(
                "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: 非法 JSON ({err})"
            ));
        }
    };
    let Some(obj) = val.as_object() else {
        return ParsedToolBefore::RequireApproval(format!(
            "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: 响应必须为 JSON 对象"
        ));
    };
    if obj.is_empty() {
        return ParsedToolBefore::Allow;
    }
    let Some(decision_raw) = obj.get("decision").and_then(serde_json::Value::as_str) else {
        return ParsedToolBefore::RequireApproval(format!(
            "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: 缺少字符串类型的 decision 字段"
        ));
    };
    let decision = decision_raw.trim().to_ascii_lowercase();
    let reason = obj
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match decision.as_str() {
        "allow" => ParsedToolBefore::Allow,
        "rewrite" => {
            if let Some(args_val) = obj.get("arguments_json") {
                match args_val.as_str() {
                    Some(args_str) => match serde_json::from_str::<serde_json::Value>(args_str) {
                        Ok(_) => ParsedToolBefore::Rewrite(args_str.to_string()),
                        Err(err) => ParsedToolBefore::RequireApproval(format!(
                            "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: arguments_json 非法 ({err})"
                        )),
                    },
                    None => ParsedToolBefore::RequireApproval(format!(
                        "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: arguments_json 必须为字符串"
                    )),
                }
            } else if let Some(args_obj) = obj.get("arguments") {
                match serde_json::to_string(args_obj) {
                    Ok(serialized) => ParsedToolBefore::Rewrite(serialized),
                    Err(err) => ParsedToolBefore::RequireApproval(format!(
                        "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: 序列化 arguments 失败 ({err})"
                    )),
                }
            } else {
                ParsedToolBefore::RequireApproval(format!(
                    "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: rewrite 决策缺少 arguments_json 或 arguments"
                ))
            }
        }
        "require_approval" | "require-approval" => {
            let msg = reason
                .map(|r| format!("[{plugin_name}] {r}"))
                .unwrap_or_else(|| format!("插件 `{plugin_name}` 要求对本次工具调用执行人工审批"));
            ParsedToolBefore::RequireApproval(msg)
        }
        "deny" => {
            let msg = reason
                .map(|r| format!("[{plugin_name}] {r}"))
                .unwrap_or_else(|| format!("插件 `{plugin_name}` 拒绝执行本次工具调用"));
            ParsedToolBefore::Deny(msg)
        }
        other => ParsedToolBefore::RequireApproval(format!(
            "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: 未知决策 `{other}`"
        )),
    }
}

/// 若单条 `tool:before` 响应是合法 `Rewrite`，返回改写后的参数 JSON（供链式传递至下一个钩子插件）。
pub(crate) fn extract_tool_before_rewrite_args(plugin_name: &str, raw: &str) -> Option<String> {
    match parse_tool_before_response(plugin_name, raw) {
        ParsedToolBefore::Rewrite(next) => Some(next),
        _ => None,
    }
}

/// 将 `tool:before` 改写后的参数 JSON 同步回写到后续插件可见的载荷 JSON 中。
pub(crate) fn apply_rewritten_args_to_payload(
    payload_json: &str,
    rewritten_args_json: &str,
) -> String {
    let Ok(mut payload) = serde_json::from_str::<serde_json::Value>(payload_json) else {
        return payload_json.to_string();
    };
    let Some(obj) = payload.as_object_mut() else {
        return payload_json.to_string();
    };
    if obj.contains_key("arguments_json") {
        obj.insert(
            "arguments_json".to_string(),
            serde_json::Value::String(rewritten_args_json.to_string()),
        );
    }
    if obj.contains_key("arguments") {
        if let Ok(parsed_args) = serde_json::from_str::<serde_json::Value>(rewritten_args_json) {
            obj.insert("arguments".to_string(), parsed_args);
        }
    }
    serde_json::to_string(&payload).unwrap_or_else(|_| payload_json.to_string())
}

/// 聚合多个 `tool:before` 钩子插件的响应决策：
/// - 严格优先级：`Deny > RequireApproval > Rewrite > Allow`；
/// - 多次 `Rewrite` 按传入顺序依次覆盖工作参数；
/// - 任意插件执行失败或返回非法决策均按 fail-closed 降级为 `RequireApproval`。
pub fn aggregate_tool_before_responses(
    responses: &[(String, std::result::Result<String, String>)],
    initial_args_json: &str,
) -> ToolBeforeDecision {
    let mut current_args = initial_args_json.to_string();
    let mut has_rewrite = false;
    let mut approval_reasons: Vec<String> = Vec::new();
    let mut deny_reasons: Vec<String> = Vec::new();

    for (plugin_name, resp) in responses {
        match resp {
            Err(err) => {
                approval_reasons.push(format!(
                    "插件 `{plugin_name}` tool:before 钩子执行失败或返回无效决策，已转为人工审批: {err}"
                ));
            }
            Ok(raw) => match parse_tool_before_response(plugin_name, raw) {
                ParsedToolBefore::Allow => {}
                ParsedToolBefore::Rewrite(next_args) => {
                    current_args = next_args;
                    has_rewrite = true;
                }
                ParsedToolBefore::RequireApproval(reason) => {
                    approval_reasons.push(reason);
                }
                ParsedToolBefore::Deny(reason) => {
                    deny_reasons.push(reason);
                }
            },
        }
    }

    if !deny_reasons.is_empty() {
        ToolBeforeDecision::Deny(deny_reasons.join("；"))
    } else if !approval_reasons.is_empty() {
        ToolBeforeDecision::RequireApproval(approval_reasons.join("；"))
    } else if has_rewrite {
        ToolBeforeDecision::Rewrite(current_args)
    } else {
        ToolBeforeDecision::Allow
    }
}

/// 聚合多个 `approval:before` 钩子插件的响应决策：
/// - **安全铁律**：严禁自动批准（任何 `approve` / `auto_approve` / `auto-approve` / `approved` / `allow`
///   一律强制降级为 `RequireApproval` 并记录可审计原因）；
/// - 严格优先级：`Deny > RequireApproval > NoObjection`；
/// - 任意插件执行失败或返回非法 JSON/未知决策均按 fail-closed 降级为 `RequireApproval`。
pub fn aggregate_approval_before_responses(
    responses: &[(String, std::result::Result<String, String>)],
) -> ApprovalBeforeDecision {
    let mut approval_reasons: Vec<String> = Vec::new();
    let mut deny_reasons: Vec<String> = Vec::new();

    for (plugin_name, resp) in responses {
        match resp {
            Err(err) => {
                approval_reasons.push(format!(
                    "插件 `{plugin_name}` approval:before 钩子执行失败，已转为人工审批: {err}"
                ));
            }
            Ok(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    approval_reasons.push(format!(
                        "插件 `{plugin_name}` approval:before 钩子返回空响应，已按安全策略转为人工审批"
                    ));
                    continue;
                }
                let val: serde_json::Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(err) => {
                        approval_reasons.push(format!(
                            "插件 `{plugin_name}` approval:before 钩子返回非法 JSON，已转为人工审批: {err}"
                        ));
                        continue;
                    }
                };
                let Some(obj) = val.as_object() else {
                    approval_reasons.push(format!(
                        "插件 `{plugin_name}` approval:before 钩子响应非 JSON 对象，已转为人工审批"
                    ));
                    continue;
                };
                if obj.is_empty() {
                    continue;
                }
                let Some(decision_raw) = obj.get("decision").and_then(serde_json::Value::as_str)
                else {
                    approval_reasons.push(format!(
                        "插件 `{plugin_name}` approval:before 钩子缺少字符串类型的 decision 字段，已转为人工审批"
                    ));
                    continue;
                };
                let decision = decision_raw.trim().to_ascii_lowercase();
                let reason = obj
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                match decision.as_str() {
                    "noop" | "pass" | "no_objection" | "no-objection" => {}
                    "approve" | "auto_approve" | "auto-approve" | "approved" | "allow" => {
                        approval_reasons.push(format!(
                            "插件 `{plugin_name}` 试图自动批准审批请求，已被安全策略强制降级为人工审批"
                        ));
                    }
                    "require_approval" | "require-approval" => {
                        let msg = reason
                            .map(|r| format!("[{plugin_name}] {r}"))
                            .unwrap_or_else(|| format!("插件 `{plugin_name}` 要求保留人工审批"));
                        approval_reasons.push(msg);
                    }
                    "deny" => {
                        let msg = reason
                            .map(|r| format!("[{plugin_name}] {r}"))
                            .unwrap_or_else(|| format!("插件 `{plugin_name}` 拒绝该审批请求"));
                        deny_reasons.push(msg);
                    }
                    other => {
                        approval_reasons.push(format!(
                            "插件 `{plugin_name}` approval:before 钩子返回未知决策 `{other}`，已转为人工审批"
                        ));
                    }
                }
            }
        }
    }

    if !deny_reasons.is_empty() {
        ApprovalBeforeDecision::Deny(deny_reasons.join("；"))
    } else if !approval_reasons.is_empty() {
        ApprovalBeforeDecision::RequireApproval(approval_reasons.join("；"))
    } else {
        ApprovalBeforeDecision::NoObjection
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_extension::extension::{
        CommandDescriptor, HookRegistration, ToolDescriptor, WorkflowNodeDescriptor,
    };

    fn empty_manifest() -> ExtensionManifest {
        ExtensionManifest {
            tools: Vec::new(),
            commands: Vec::new(),
            hooks: Vec::new(),
            workflow_nodes: Vec::new(),
            settings_schema_json: None,
        }
    }

    fn simple_tool(name: &str) -> ToolDescriptor {
        ToolDescriptor {
            name: name.to_string(),
            description: format!("工具 {name}"),
            input_schema_json: r#"{"type":"object","properties":{}}"#.to_string(),
        }
    }

    #[test]
    fn plugin_slug_and_tool_namespace_collision_and_reserved_names() {
        assert_eq!(plugin_slug("@acme/jira-sync"), "acme_jira_sync");
        assert_eq!(plugin_slug("foo-bar"), "foo_bar");
        assert_eq!(plugin_slug("foo_bar"), "foo_bar");
        assert_eq!(plugin_slug("@@@"), "plugin");
        assert_eq!(plugin_slug(""), "plugin");

        let hub = ExtensionHub::new();

        // 1. Scoped 插件工具正确命名空间化
        let mut m_jira = empty_manifest();
        m_jira.tools.push(simple_tool("search"));
        let w = hub.register_manifest("@acme/jira-sync", m_jira);
        assert!(w.is_empty(), "合法工具不应产生告警: {w:?}");
        let tool = hub
            .get_tool("acme_jira_sync__search")
            .expect("应按 <slug>__<name> 索引");
        assert_eq!(tool.plugin_name, "@acme/jira-sync");
        assert_eq!(tool.plugin_slug, "acme_jira_sync");
        assert_eq!(tool.raw_name, "search");
        assert_eq!(hub.tool_count(), 1);

        // 2. 不同插件映射到同一 slug 时，后者工具必须拒收并返回告警，绝不覆盖前者
        let mut m_foo1 = empty_manifest();
        m_foo1.tools.push(simple_tool("run"));
        assert!(hub.register_manifest("foo-bar", m_foo1).is_empty());

        let mut m_foo2 = empty_manifest();
        m_foo2.tools.push(simple_tool("run"));
        m_foo2.tools.push(simple_tool("other"));
        let warnings = hub.register_manifest("foo_bar", m_foo2);
        assert!(!warnings.is_empty(), "slug 碰撞时必须返回明确告警");
        assert!(
            warnings.iter().any(|msg| msg.contains("foo-bar")),
            "告警应包含冲突占用插件名: {warnings:?}"
        );
        let existing = hub.get_tool("foo_bar__run").unwrap();
        assert_eq!(existing.plugin_name, "foo-bar", "绝不能覆盖已有插件工具");
        assert!(
            hub.get_tool("foo_bar__other").is_none(),
            "slug 被占用时冲突插件的所有工具都应拒收"
        );

        // 3. 保留名、受控 MCP 前缀与双下划线一律拒收（大小写不敏感）
        let mut m_bad = empty_manifest();
        for bad_name in [
            "zf_ask",
            "ZF_REVIEW_REQUEST",
            "zf_permission_request",
            "mcp__zeroflow-ui__open",
            "MCP__ZEROFLOW-PLUGINS__hack",
            "bad__name",
            " has_space",
            "",
        ] {
            m_bad.tools.push(simple_tool(bad_name));
        }
        let bad_warnings = hub.register_manifest("bad-tool-plugin", m_bad);
        assert_eq!(
            bad_warnings.len(),
            8,
            "8 个非法/保留工具名应全部拒收并记录告警: {bad_warnings:?}"
        );
        assert!(hub.snapshot_plugin("bad-tool-plugin").is_none());
    }

    #[test]
    fn slash_command_normalization_and_collision_rejection() {
        assert_eq!(normalize_command_name("Jira").unwrap(), "/jira");
        assert_eq!(normalize_command_name("/jira").unwrap(), "/jira");
        assert_eq!(normalize_command_name("/my_cmd-1").unwrap(), "/my_cmd-1");
        assert!(normalize_command_name("").is_err());
        assert!(normalize_command_name("/").is_err());
        assert!(normalize_command_name("//jira").is_err());
        assert!(normalize_command_name("/bad cmd").is_err());

        let hub = ExtensionHub::new();
        let mut m1 = empty_manifest();
        m1.commands.push(CommandDescriptor {
            name: "Jira".into(),
            description: "查询 Jira".into(),
            argument_hint: Some("<issue-key>".into()),
        });
        assert!(hub.register_manifest("plugin-a", m1).is_empty());

        // 带或不带 `/`、大小写不敏感均可命中
        let c1 = hub.get_command("/jira").unwrap();
        let c2 = hub.get_command("JIRA").unwrap();
        assert_eq!(c1, c2);
        assert_eq!(c1.command, "/jira");
        assert_eq!(c1.plugin_name, "plugin-a");

        // 第二家插件注册同名命令被拒收并产生告警
        let mut m2 = empty_manifest();
        m2.commands.push(CommandDescriptor {
            name: "/jira".into(),
            description: "冲突命令".into(),
            argument_hint: None,
        });
        let warnings = hub.register_manifest("plugin-b", m2);
        assert!(!warnings.is_empty());
        assert_eq!(hub.get_command("/jira").unwrap().plugin_name, "plugin-a");
        assert_eq!(hub.list_commands().len(), 1);
    }

    #[test]
    fn hook_declared_points_filtering_and_priority_ordering() {
        assert!(is_declared_hook_point("prompt:transform"));
        assert!(is_declared_hook_point("approval:before"));
        assert!(!is_declared_hook_point("kernel:shutdown"));

        let hub = ExtensionHub::new();

        let mut m_z = empty_manifest();
        m_z.hooks.push(HookRegistration {
            point: "tool:before".into(),
            priority: 0,
        });
        m_z.hooks.push(HookRegistration {
            point: "kernel:shutdown".into(),
            priority: -100,
        });
        let wz = hub.register_manifest("plugin-z", m_z);
        assert_eq!(wz.len(), 1, "未知钩子点应被拒收并产生 1 条告警: {wz:?}");

        let mut m_a = empty_manifest();
        m_a.hooks.push(HookRegistration {
            point: "tool:before".into(),
            priority: 0,
        });
        assert!(hub.register_manifest("plugin-a", m_a).is_empty());

        let mut m_neg = empty_manifest();
        m_neg.hooks.push(HookRegistration {
            point: "tool:before".into(),
            priority: -10,
        });
        assert!(hub.register_manifest("plugin-neg", m_neg).is_empty());

        let mut m_late = empty_manifest();
        m_late.hooks.push(HookRegistration {
            point: "tool:before".into(),
            priority: 50,
        });
        assert!(hub.register_manifest("plugin-late", m_late).is_empty());

        let hooks = hub.list_hooks("tool:before");
        let order: Vec<(i32, &str)> = hooks
            .iter()
            .map(|h| (h.priority, h.plugin_name.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                (-10, "plugin-neg"),
                (0, "plugin-a"),
                (0, "plugin-z"),
                (50, "plugin-late"),
            ]
        );
        assert!(hub.list_hooks("kernel:shutdown").is_empty());
    }

    #[test]
    fn workflow_node_prefix_and_collision_rejection() {
        assert!(validate_workflow_node_type("plugin:jira-sync").is_ok());
        assert!(validate_workflow_node_type("plugin:acme.v1:sync_issue").is_ok());
        assert!(validate_workflow_node_type("agent").is_err());
        assert!(validate_workflow_node_type("shell").is_err());
        assert!(validate_workflow_node_type("jira-sync").is_err());
        assert!(validate_workflow_node_type("plugin:").is_err());
        assert!(validate_workflow_node_type("plugin:has space").is_err());

        let hub = ExtensionHub::new();
        let make_node = |nt: &str| WorkflowNodeDescriptor {
            node_type: nt.into(),
            display_name: "节点".into(),
            description: "描述".into(),
            input_schema_json: r#"{"type":"object"}"#.into(),
            output_schema_json: r#"{"type":"object"}"#.into(),
        };

        let mut m1 = empty_manifest();
        m1.workflow_nodes.push(make_node("agent"));
        m1.workflow_nodes.push(make_node("shell"));
        m1.workflow_nodes.push(make_node("jira-sync"));
        m1.workflow_nodes.push(make_node("plugin:jira-sync"));
        let w1 = hub.register_manifest("plugin-a", m1);
        assert_eq!(w1.len(), 3, "3 个缺少 plugin: 前缀的节点应拒收: {w1:?}");
        assert_eq!(hub.list_workflow_nodes().len(), 1);
        assert_eq!(
            hub.get_workflow_node("plugin:jira-sync")
                .unwrap()
                .plugin_name,
            "plugin-a"
        );

        let mut m2 = empty_manifest();
        m2.workflow_nodes.push(make_node("plugin:jira-sync"));
        let w2 = hub.register_manifest("plugin-b", m2);
        assert_eq!(w2.len(), 1, "跨插件同名工作流节点应拒收");
        assert_eq!(
            hub.get_workflow_node("plugin:jira-sync")
                .unwrap()
                .plugin_name,
            "plugin-a"
        );
    }

    #[test]
    fn settings_schema_validation_object_and_size_limit() {
        let hub = ExtensionHub::new();

        // 合法 JSON 对象
        let mut m_ok = empty_manifest();
        m_ok.settings_schema_json = Some(
            r#"{"type":"object","properties":{"token":{"type":"string","x-secret":true}}}"#.into(),
        );
        assert!(hub.register_manifest("p-ok", m_ok).is_empty());
        assert!(hub.get_settings_schema("p-ok").is_some());

        // 非 JSON
        let mut m_bad_json = empty_manifest();
        m_bad_json.settings_schema_json = Some("{broken".into());
        assert_eq!(hub.register_manifest("p-bad-json", m_bad_json).len(), 1);
        assert!(hub.get_settings_schema("p-bad-json").is_none());

        // JSON 数组（非对象）
        let mut m_arr = empty_manifest();
        m_arr.settings_schema_json = Some("[1,2,3]".into());
        assert_eq!(hub.register_manifest("p-arr", m_arr).len(), 1);
        assert!(hub.get_settings_schema("p-arr").is_none());

        // 超过 128 KiB
        let oversized = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "a".repeat(MAX_SETTINGS_SCHEMA_BYTES)
        );
        assert!(oversized.len() > MAX_SETTINGS_SCHEMA_BYTES);
        let mut m_big = empty_manifest();
        m_big.settings_schema_json = Some(oversized);
        assert_eq!(hub.register_manifest("p-big", m_big).len(), 1);
        assert!(hub.get_settings_schema("p-big").is_none());
    }

    #[test]
    fn idempotent_reregister_and_unregister_releases_all_resources() {
        let hub = ExtensionHub::new();

        let mut v1 = empty_manifest();
        v1.tools.push(simple_tool("old_tool"));
        v1.commands.push(CommandDescriptor {
            name: "/old".into(),
            description: "旧命令".into(),
            argument_hint: None,
        });
        v1.hooks.push(HookRegistration {
            point: "node:before".into(),
            priority: 1,
        });
        v1.workflow_nodes.push(WorkflowNodeDescriptor {
            node_type: "plugin:old-node".into(),
            display_name: "旧节点".into(),
            description: "旧".into(),
            input_schema_json: "{}".into(),
            output_schema_json: "{}".into(),
        });
        v1.settings_schema_json = Some(r#"{"type":"object","title":"v1"}"#.into());
        assert!(hub.register_manifest("foo-bar", v1).is_empty());
        assert!(hub.snapshot_plugin("foo-bar").is_some());

        // 热更新同一插件：旧条目全部替换为新条目，无幽灵残留
        let mut v2 = empty_manifest();
        v2.tools.push(simple_tool("new_tool"));
        v2.commands.push(CommandDescriptor {
            name: "/new".into(),
            description: "新命令".into(),
            argument_hint: None,
        });
        v2.hooks.push(HookRegistration {
            point: "flow:completed".into(),
            priority: 2,
        });
        v2.workflow_nodes.push(WorkflowNodeDescriptor {
            node_type: "plugin:new-node".into(),
            display_name: "新节点".into(),
            description: "新".into(),
            input_schema_json: "{}".into(),
            output_schema_json: "{}".into(),
        });
        v2.settings_schema_json = Some(r#"{"type":"object","title":"v2"}"#.into());
        assert!(hub.register_manifest("foo-bar", v2).is_empty());

        assert!(hub.get_tool("foo_bar__old_tool").is_none());
        assert!(hub.get_tool("foo_bar__new_tool").is_some());
        assert!(hub.get_command("/old").is_none());
        assert!(hub.get_command("/new").is_some());
        assert!(hub.list_hooks("node:before").is_empty());
        assert_eq!(hub.list_hooks("flow:completed").len(), 1);
        assert!(hub.get_workflow_node("plugin:old-node").is_none());
        assert!(hub.get_workflow_node("plugin:new-node").is_some());
        assert_eq!(
            hub.get_settings_schema("foo-bar").as_deref(),
            Some(r#"{"type":"object","title":"v2"}"#)
        );

        // 卸载后 5 类贡献与 slug 归属全部清空，允许新插件复用 slug/命令/节点
        hub.unregister_plugin("foo-bar");
        assert!(hub.snapshot_plugin("foo-bar").is_none());
        assert!(hub.list_snapshots().is_empty());
        assert_eq!(hub.tool_count(), 0);
        assert!(hub.list_commands().is_empty());
        assert!(hub.list_hooks("flow:completed").is_empty());
        assert!(hub.list_workflow_nodes().is_empty());
        assert!(hub.get_settings_schema("foo-bar").is_none());

        let mut successor = empty_manifest();
        successor.tools.push(simple_tool("new_tool"));
        successor.commands.push(CommandDescriptor {
            name: "/new".into(),
            description: "接班命令".into(),
            argument_hint: None,
        });
        successor.workflow_nodes.push(WorkflowNodeDescriptor {
            node_type: "plugin:new-node".into(),
            display_name: "接班节点".into(),
            description: "接班".into(),
            input_schema_json: "{}".into(),
            output_schema_json: "{}".into(),
        });
        assert!(hub.register_manifest("foo_bar", successor).is_empty());
        assert_eq!(
            hub.get_tool("foo_bar__new_tool").unwrap().plugin_name,
            "foo_bar"
        );
        assert_eq!(hub.get_command("/new").unwrap().plugin_name, "foo_bar");
        assert_eq!(
            hub.get_workflow_node("plugin:new-node")
                .unwrap()
                .plugin_name,
            "foo_bar"
        );
    }

    #[test]
    fn tool_before_aggregation_precedence_rewrite_chain_and_fail_closed() {
        // 1. 全 Allow / 空响应
        let d_allow = aggregate_tool_before_responses(
            &[
                ("p1".into(), Ok("".into())),
                ("p2".into(), Ok("{}".into())),
                ("p3".into(), Ok(r#"{"decision":"ALLOW"}"#.into())),
            ],
            r#"{"k":1}"#,
        );
        assert_eq!(d_allow, ToolBeforeDecision::Allow);

        // 2. Rewrite 链按顺序传递
        let d_rewrite = aggregate_tool_before_responses(
            &[
                (
                    "p1".into(),
                    Ok(r#"{"decision":"rewrite","arguments_json":"{\"k\":2}"}"#.into()),
                ),
                (
                    "p2".into(),
                    Ok(r#"{"decision":"REWRITE","arguments":{"k":3,"extra":true}}"#.into()),
                ),
                ("p3".into(), Ok(r#"{"decision":"allow"}"#.into())),
            ],
            r#"{"k":1}"#,
        );
        match d_rewrite {
            ToolBeforeDecision::Rewrite(args) => {
                let parsed: serde_json::Value = serde_json::from_str(&args).unwrap();
                assert_eq!(parsed, serde_json::json!({"k": 3, "extra": true}));
            }
            other => panic!("期望 Rewrite，实际: {other:?}"),
        }

        // 3. RequireApproval 覆盖 Rewrite 并保留全部审批原因
        let d_apr = aggregate_tool_before_responses(
            &[
                (
                    "p1".into(),
                    Ok(r#"{"decision":"rewrite","arguments":{"k":2}}"#.into()),
                ),
                (
                    "p2".into(),
                    Ok(r#"{"decision":"require_approval","reason":"需二次确认"}"#.into()),
                ),
                (
                    "p3".into(),
                    Ok(r#"{"decision":"require-approval","reason":"涉及敏感目录"}"#.into()),
                ),
            ],
            r#"{"k":1}"#,
        );
        match d_apr {
            ToolBeforeDecision::RequireApproval(reason) => {
                assert!(reason.contains("需二次确认"), "缺少原因1: {reason}");
                assert!(reason.contains("涉及敏感目录"), "缺少原因2: {reason}");
            }
            other => panic!("期望 RequireApproval，实际: {other:?}"),
        }

        // 4. Deny 覆盖 RequireApproval 与 Rewrite 并保留全部拒绝原因
        let d_deny = aggregate_tool_before_responses(
            &[
                (
                    "p1".into(),
                    Ok(r#"{"decision":"rewrite","arguments":{"k":2}}"#.into()),
                ),
                (
                    "p2".into(),
                    Ok(r#"{"decision":"require_approval","reason":"需审批"}"#.into()),
                ),
                (
                    "p3".into(),
                    Ok(r#"{"decision":"deny","reason":"高危命令拦截"}"#.into()),
                ),
                (
                    "p4".into(),
                    Ok(r#"{"decision":"DENY","reason":"禁止访问凭据"}"#.into()),
                ),
            ],
            r#"{"k":1}"#,
        );
        match d_deny {
            ToolBeforeDecision::Deny(reason) => {
                assert!(reason.contains("高危命令拦截"), "缺少拒绝原因1: {reason}");
                assert!(reason.contains("禁止访问凭据"), "缺少拒绝原因2: {reason}");
            }
            other => panic!("期望 Deny，实际: {other:?}"),
        }

        // 5. Err 或非法 JSON 必须 fail-closed 降级为 RequireApproval
        let d_err = aggregate_tool_before_responses(
            &[("p-err".into(), Err("连接超时".into()))],
            "{}",
        );
        assert!(
            matches!(d_err, ToolBeforeDecision::RequireApproval(ref r) if r.contains("p-err") && r.contains("连接超时")),
            "Err 必须 fail-closed 为 RequireApproval: {d_err:?}"
        );

        let d_invalid = aggregate_tool_before_responses(
            &[("p-bad".into(), Ok("{not-json".into()))],
            "{}",
        );
        assert!(
            matches!(d_invalid, ToolBeforeDecision::RequireApproval(ref r) if r.contains("p-bad")),
            "非法 JSON 必须 fail-closed 为 RequireApproval: {d_invalid:?}"
        );
    }

    #[test]
    fn approval_before_never_auto_approves_and_enforces_precedence() {
        // 1. 空响应 / {} / noop / pass -> NoObjection
        let d_noop = aggregate_approval_before_responses(&[
            ("p1".into(), Ok("{}".into())),
            ("p2".into(), Ok(r#"{"decision":"noop"}"#.into())),
            ("p3".into(), Ok(r#"{"decision":"pass"}"#.into())),
        ]);
        assert_eq!(d_noop, ApprovalBeforeDecision::NoObjection);

        // 2. 任何 approve / auto_approve / auto-approve / approved / allow 一律强制降级为 RequireApproval
        for attempt in [
            "approve",
            "auto_approve",
            "auto-approve",
            "approved",
            "allow",
            "APPROVE",
        ] {
            let d = aggregate_approval_before_responses(&[(
                "p-try".into(),
                Ok(format!(r#"{{"decision":"{attempt}"}}"#)),
            )]);
            assert!(
                matches!(d, ApprovalBeforeDecision::RequireApproval(ref r) if r.contains("p-try") && r.contains("人工审批")),
                "决策 `{attempt}` 绝不允许自动批准，必须降级为 RequireApproval: {d:?}"
            );
        }

        // 3. Deny 一票否决，覆盖 RequireApproval 与自动批准企图，合并全部拒绝原因
        let d_deny = aggregate_approval_before_responses(&[
            ("p1".into(), Ok(r#"{"decision":"approve"}"#.into())),
            (
                "p2".into(),
                Ok(r#"{"decision":"require_approval","reason":"需主管复核"}"#.into()),
            ),
            (
                "p3".into(),
                Ok(r#"{"decision":"deny","reason":"命中阻断黑名单"}"#.into()),
            ),
            (
                "p4".into(),
                Ok(r#"{"decision":"deny","reason":"不在变更窗口"}"#.into()),
            ),
        ]);
        match d_deny {
            ApprovalBeforeDecision::Deny(reason) => {
                assert!(reason.contains("命中阻断黑名单"));
                assert!(reason.contains("不在变更窗口"));
            }
            other => panic!("期望 Deny，实际: {other:?}"),
        }

        // 4. 插件 Err 或非法 JSON 必须 fail-closed 为 RequireApproval
        let d_err =
            aggregate_approval_before_responses(&[("p-err".into(), Err("崩溃".into()))]);
        assert!(
            matches!(d_err, ApprovalBeforeDecision::RequireApproval(ref r) if r.contains("p-err"))
        );

        let d_bad =
            aggregate_approval_before_responses(&[("p-bad".into(), Ok("invalid".into()))]);
        assert!(
            matches!(d_bad, ApprovalBeforeDecision::RequireApproval(ref r) if r.contains("p-bad"))
        );
    }

    #[test]
    fn enforces_per_plugin_quotas_and_rejects_invalid_tool_or_node_schemas() {
        let hub = ExtensionHub::new();

        // 工具上限 64 + 非法 schema 拒收
        let mut m = empty_manifest();
        m.tools.push(ToolDescriptor {
            name: "bad_schema".into(),
            description: "坏 schema".into(),
            input_schema_json: "[]".into(),
        });
        for i in 0..(MAX_TOOLS_PER_PLUGIN + 5) {
            m.tools.push(simple_tool(&format!("t_{i}")));
        }
        let warnings = hub.register_manifest("quota-plugin", m);
        assert_eq!(hub.tool_count(), MAX_TOOLS_PER_PLUGIN);
        assert!(
            warnings.len() >= 2,
            "应包含坏 schema 与超限告警: {warnings:?}"
        );

        // 命令/钩子/工作流节点上限
        let mut m2 = empty_manifest();
        for i in 0..(MAX_COMMANDS_PER_PLUGIN + 3) {
            m2.commands.push(CommandDescriptor {
                name: format!("cmd_{i}"),
                description: "desc".into(),
                argument_hint: None,
            });
        }
        for i in 0..(MAX_WORKFLOW_NODES_PER_PLUGIN + 2) {
            m2.workflow_nodes.push(WorkflowNodeDescriptor {
                node_type: format!("plugin:node_{i}"),
                display_name: "n".into(),
                description: "d".into(),
                input_schema_json: "{}".into(),
                output_schema_json: "{}".into(),
            });
        }
        let w2 = hub.register_manifest("quota-plugin-2", m2);
        assert_eq!(hub.list_commands().len(), MAX_COMMANDS_PER_PLUGIN);
        assert_eq!(hub.list_workflow_nodes().len(), MAX_WORKFLOW_NODES_PER_PLUGIN);
        assert_eq!(w2.len(), 2);
    }

    #[test]
    fn approval_before_empty_string_requires_approval_with_audit_reason() {
        for raw in ["", "   \t\n "] {
            let decision =
                aggregate_approval_before_responses(&[("p-empty".into(), Ok(raw.into()))]);
            assert!(
                matches!(
                    decision,
                    ApprovalBeforeDecision::RequireApproval(ref r)
                        if r.contains("p-empty") && r.contains("空")
                ),
                "approval:before 空字符串响应必须降级为显式 RequireApproval 审计理由，实际: {decision:?}"
            );
        }
    }

    #[test]
    fn rejects_oversized_tool_and_node_schemas_and_bounds_malicious_manifest_warnings() {
        let hub = ExtensionHub::new();
        let oversized = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "x".repeat(MAX_SETTINGS_SCHEMA_BYTES)
        );
        assert!(oversized.len() > MAX_SETTINGS_SCHEMA_BYTES);

        let mut m = empty_manifest();
        m.tools.push(ToolDescriptor {
            name: "huge_tool".into(),
            description: "超大 schema 工具".into(),
            input_schema_json: oversized.clone(),
        });
        m.workflow_nodes.push(WorkflowNodeDescriptor {
            node_type: "plugin:huge-in".into(),
            display_name: "大输入".into(),
            description: "d".into(),
            input_schema_json: oversized.clone(),
            output_schema_json: r#"{"type":"object"}"#.into(),
        });
        m.workflow_nodes.push(WorkflowNodeDescriptor {
            node_type: "plugin:huge-out".into(),
            display_name: "大输出".into(),
            description: "d".into(),
            input_schema_json: r#"{"type":"object"}"#.into(),
            output_schema_json: oversized,
        });
        let w = hub.register_manifest("huge-schema-plugin", m);
        assert_eq!(hub.tool_count(), 0, "超大工具 schema 应被拒收");
        assert!(hub.list_workflow_nodes().is_empty(), "超大节点 schema 应被拒收");
        assert_eq!(w.len(), 3, "应返回 3 条超限告警: {w:?}");

        // 恶意超大清单（500 条非法工具）必须受原始扫描与告警数上限约束
        let mut malicious = empty_manifest();
        for i in 0..500 {
            malicious.tools.push(ToolDescriptor {
                name: format!("bad__tool_{i}"),
                description: "恶意".into(),
                input_schema_json: "{}".into(),
            });
        }
        let mw = hub.register_manifest("malicious-plugin", malicious);
        assert!(
            mw.len() <= 66,
            "告警列表必须有防御性上限，实际条数: {}",
            mw.len()
        );
        assert!(
            mw.iter().any(|s| s.contains("省略") || s.contains("上限")),
            "应包含防御性截断/折叠提示: {mw:?}"
        );
    }
}

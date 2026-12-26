# 核心引擎去耦合、资产去污染与工作流级配置实施计划（子项目 2）

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 彻底消除 ZeroFlow 核心引擎、内置资产、后端工作台、市场测试与桌面端中对特定工作流/插件（`superpowers` / `sp-*`）的硬编码耦合，落地通用工作流声明式治理机制（`session_reminders` + `security_floor.forbidden_write_paths`）并完整打通工作流级 `skills` / `mcp` / `hooks` / `custom_hooks` 全链路配置与编排工坊 UI。

**Architecture:** 在 `zf-contracts` 扩展向后兼容的 `WorkflowSpec` / `SharedConfig` / `SecurityFloor` Schema 与多层配置合并，泛化 `hook_rules` 路径写保护引擎以支撑任意工作流声明的禁写前缀；在 `zf-engine` 移除 `SessionStart` 特定插件硬编码并按规则过滤注入 `session_reminders`；在 `zf-workbench` / `zf-market` / `apps/desktop` 全部改为元数据驱动的只读与内置判定，并将原硬编码纪律迁回 `official-plugins/superpowers/workflow.zf.yaml` 同时加固 `brainstorm` 强交互门禁。

**Tech Stack:** Rust Workspace (`zf-contracts`, `zf-engine`, `zf-market`, `zf-orchestrator`, `zf-workbench`), Tauri v2, React 19, TypeScript, Vite, `js-yaml`, `lucide-react`.

## Global Constraints

- 对话交流、文档与新增/修改的代码注释统一使用**中文**。
- 严格遵守 `AGENTS.md`：React Hooks 严禁出现在任何提前 `return` 之后；桌面端样式严禁硬编码色值（统一使用 `tokens.css` CSS 变量）、严禁 Emoji 图标、严禁低于 `11px` 的字号、严禁 `transition: all`、纯图标按钮必须同时带 `title` 与 `aria-label`。
- 所有新增 DSL 字段均带 `#[serde(default)]`，保持对存量 `.zf.yaml` 100% 向后兼容。
- 每次提交前确认 `git status`，不混入无关草稿或临时文件；未经用户明确要求，严禁执行 `git push`。
- 本机环境禁止 `rg` 通过 `rtk` 触发兼容问题，终端搜索统一使用 `git grep`。

---

## 文件改动全景

| 文件 | 职责归属 | 对应任务 |
|---|---|---|
| `crates/zf-contracts/src/dsl.rs` | 扩展 `SharedConfig.custom_hooks`、`NodeSpec.custom_hooks`、`ReminderTrigger`、`SessionReminderSpec`、`WorkflowSpec.session_reminders`、`SecurityFloor.forbidden_write_paths` 及校验与合并 | Task 1 |
| `crates/zf-contracts/src/hook_rules.rs` | `PreToolRuleOptions.forbidden_write_paths` 与通用受保护路径文件/Shell 写拦截 | Task 2 |
| `crates/zf-engine/src/ipc_handler.rs` | 移除 `is_superpowers` 硬编码；`PreToolUse` 透传 `forbidden_write_paths`；`SessionStart` 通用渲染 `session_reminders` | Task 3 |
| `official-plugins/superpowers/workflow.zf.yaml` | 声明式迁回 `forbidden_write_paths` 与 `session_reminders`（全局纪律 + `brainstorm` 门禁） | Task 3 |
| `official-plugins/superpowers/agents/architect-designer.md` & `skills/brainstorming/SKILL.md` | 覆写 ZeroFlow 节点模式，禁止跳过澄清直接出设计规格 | Task 3 |
| `crates/zf-engine/tests/v6_superpowers_rsi_e2e.rs` | 新增非 `superpowers` 通用声明式治理 E2E 验证，回归验证既有断言 | Task 3 |
| `crates/zf-workbench/src/service.rs` & `state.rs` | 去除 3 处 `== "superpowers"` 与 `id.starts_with("sp-")` 硬编码，从 `SKILL.md` frontmatter 解析 `tags` | Task 4 |
| `crates/zf-market/src/lib.rs` | 官方插件测试改为动态扫描 `official-plugins/*` | Task 4 |
| `builtins/agents/worker.md`, `builtins/skills/zf-core/SKILL.md`, `builtins/skills/zf-orchestrator/references/loop-and-recovery.md`, `crates/zf-engine/src/rsi.rs`, `crates/zf-orchestrator/src/orchestrator.rs`, `apps/desktop/src/views/FlowDetailView.tsx`, `apps/desktop/src/views/WorkflowStudioView.tsx` | 清理全部核心内置资产、引擎注释与前端占位符中的特定插件污染 | Task 5 |
| `apps/desktop/src/components/studio/studioModel.ts` & `apps/desktop/src/preview/mockBackend.ts` | 去 `=== "superpowers"` 判定；升级强类型 `StudioSharedConfig` / `StudioSessionReminder` / `StudioSecurityFloor` 与无损往返/诊断；Mock 全部元数据化并补可编辑自定义流样例 | Task 6 |
| `apps/desktop/src/views/WorkflowStudioView.tsx` & `apps/desktop/src/components/studio/WorkflowInspectorPanel.tsx` | 透传 `sharedSkills` / `sharedMcps`；在流程属性面板新增「工作流共享配置（Skills / MCP / 自定义 Hooks）」「会话恢复提醒」与「安全策略（`protect_secrets` + `forbidden_write_paths`）」可视化编辑 | Task 7 |

---

### Task 1: 工作流 DSL Schema 扩展、静态校验与多层配置合并

**Files:**
- Modify: `crates/zf-contracts/src/dsl.rs:124-245`
- Modify: `crates/zf-contracts/src/dsl.rs:353-415`
- Modify: `crates/zf-contracts/src/dsl.rs:564-602`
- Modify: `crates/zf-contracts/src/dsl.rs:820-875`
- Modify: `crates/zf-contracts/src/dsl.rs:968-1015`
- Modify: `crates/zf-contracts/src/dsl.rs:1210-1230`
- Test: `crates/zf-contracts/src/dsl.rs`（文件末尾 `mod tests`）

**Interfaces:**
- Consumes: `crate::agent::{AgentHookConfig, AgentHookKind}`
- Produces:
  - `pub enum ReminderTrigger { Always, RecoveryOnly }`
  - `pub struct SessionReminderSpec { pub title: Option<String>, pub content: String, pub when: ReminderTrigger, pub roles: Vec<String>, pub nodes: Vec<String> }`
  - `WorkflowSpec.session_reminders: Vec<SessionReminderSpec>`
  - `SharedConfig.custom_hooks: Vec<AgentHookConfig>`
  - `NodeSpec.custom_hooks: Vec<AgentHookConfig>`
  - `SecurityFloor.forbidden_write_paths: Vec<String>`
  - `pub fn validate_forbidden_write_path(raw: &str) -> Result<(), DslError>`
  - `resolve_merged_execution_config(...)` 合并 `Workflow.shared.custom_hooks → Node.custom_hooks → Agent.custom_hooks`（同 `id` 后者覆盖前者）

- [ ] **Step 1: 编写失败的单元测试（TDD 红灯）**

在 `crates/zf-contracts/src/dsl.rs` 的 `#[cfg(test)] mod tests` 末尾追加 4 个测试：

```rust
    #[test]
    fn workflow_governance_and_shared_custom_hooks_roundtrip() {
        let yaml = r#"
schema: zeroflow/v1
id: custom-gov-flow
name: 通用治理与共享配置测试
version: 1.0.0
shared:
  skills:
    - review-checklist
  mcp:
    - docs-server
  hooks:
    - custom-audit
  custom_hooks:
    - id: lint-after-write
      kind: command
      event: PostToolUse
      matcher: Write|Edit
      command: "echo lint"
      timeout_ms: 5000
      enabled: true
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/drafts
    - .private-state/
session_reminders:
  - title: 全局纪律
    when: always
    content: "优先写测试再写代码。"
  - title: 压缩恢复提醒
    when: recovery_only
    roles: [executor]
    nodes: [design]
    content: "恢复后先执行 zf resume。"
nodes:
  - id: design
    order: 1
    name: 设计
    custom_hooks:
      - id: lint-after-write
        kind: command
        event: PostToolUse
        matcher: Write
        command: "echo node-override"
        timeout_ms: 3000
        enabled: true
      - id: design-stop
        kind: command
        event: Stop
        matcher: "*"
        command: "echo done"
        enabled: true
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        assert_eq!(wf.shared.skills, vec!["review-checklist"]);
        assert_eq!(wf.shared.mcp, vec!["docs-server"]);
        assert_eq!(wf.shared.custom_hooks.len(), 1);
        assert_eq!(wf.security_floor.forbidden_write_paths, vec!["docs/drafts", ".private-state/"]);
        assert_eq!(wf.session_reminders.len(), 2);
        assert_eq!(wf.session_reminders[0].when, ReminderTrigger::Always);
        assert_eq!(wf.session_reminders[1].when, ReminderTrigger::RecoveryOnly);
        assert_eq!(wf.session_reminders[1].roles, vec!["executor"]);
        assert_eq!(wf.session_reminders[1].nodes, vec!["design"]);

        let dumped = serialize_workflow_yaml(&wf).unwrap();
        let reparsed = parse_workflow_yaml(&dumped).unwrap();
        assert_eq!(reparsed.session_reminders, wf.session_reminders);
        assert_eq!(reparsed.security_floor.forbidden_write_paths, wf.security_floor.forbidden_write_paths);
        assert_eq!(reparsed.shared.custom_hooks.len(), 1);
    }

    #[test]
    fn resolve_merged_merges_workflow_node_and_agent_custom_hooks_by_id() {
        let yaml = r#"
schema: zeroflow/v1
id: merge-hooks-test
name: Hook 多层合并测试
version: 1.0.0
shared:
  skills: [wf-skill]
  mcp: [wf-mcp]
  custom_hooks:
    - id: hk-shared
      kind: command
      event: PostToolUse
      matcher: "*"
      command: "echo wf"
      enabled: true
    - id: hk-override
      kind: command
      event: PreToolUse
      matcher: Bash
      command: "echo from-wf"
      enabled: true
nodes:
  - id: work
    order: 1
    name: 执行
    custom_hooks:
      - id: hk-override
        kind: command
        event: PreToolUse
        matcher: Bash
        command: "echo from-node"
        enabled: true
      - id: hk-node
        kind: command
        event: Stop
        matcher: "*"
        command: "echo node-stop"
        enabled: true
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        let node = wf.nodes.iter().find(|n| n.id == "work").unwrap();
        let agent_layer = AgentConfigLayer {
            id: "dev".into(),
            custom_hooks: vec![
                AgentHookConfig {
                    id: "hk-override".into(),
                    kind: crate::agent::AgentHookKind::Command,
                    event: "PreToolUse".into(),
                    matcher: "Bash".into(),
                    command: "echo from-agent".into(),
                    timeout_ms: Some(2000),
                    enabled: true,
                },
                AgentHookConfig {
                    id: "hk-agent".into(),
                    kind: crate::agent::AgentHookKind::Command,
                    event: "PostToolUse".into(),
                    matcher: "*".into(),
                    command: "echo agent-post".into(),
                    timeout_ms: None,
                    enabled: true,
                },
            ],
            ..Default::default()
        };

        let eff = resolve_merged_execution_config(None, None, &wf, node, Some(&agent_layer));
        assert!(eff.skills.contains(&"wf-skill".to_string()));
        assert!(eff.mcp.contains(&"wf-mcp".to_string()));
        let ids: Vec<&str> = eff.custom_hooks.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["hk-shared", "hk-override", "hk-node", "hk-agent"]);
        let overridden = eff.custom_hooks.iter().find(|h| h.id == "hk-override").unwrap();
        assert_eq!(overridden.command, "echo from-agent");
    }

    #[test]
    fn reject_invalid_forbidden_write_paths_and_session_reminders_and_custom_hooks() {
        // 1. 禁止 "." 误锁整个工作区
        let bad_dot = r#"
schema: zeroflow/v1
id: bad-dot
name: Bad
version: 1.0.0
security_floor:
  forbidden_write_paths: ["."]
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(parse_workflow_yaml(bad_dot), Err(DslError::UnsafePath(_))));

        // 2. 禁止 ".." 逃逸路径
        let bad_parent = bad_dot.replace(r#"["."]"#, r#"["../outside"]"#);
        assert!(matches!(parse_workflow_yaml(&bad_parent), Err(DslError::UnsafePath(_))));

        // 3. 禁止空正文 reminder
        let bad_rem = r#"
schema: zeroflow/v1
id: bad-rem
name: Bad
version: 1.0.0
session_reminders:
  - content: "   "
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_rem),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        // 4. 禁止非法 role
        let bad_role = r#"
schema: zeroflow/v1
id: bad-role
name: Bad
version: 1.0.0
session_reminders:
  - content: "ok"
    roles: ["admin"]
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_role),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        // 5. 禁止启用中的命令型 Hook 命令为空或事件非法
        let bad_hook = r#"
schema: zeroflow/v1
id: bad-hook
name: Bad
version: 1.0.0
shared:
  custom_hooks:
    - id: h1
      kind: command
      event: UnknownEvent
      command: "echo 1"
      enabled: true
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_hook),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));
    }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p zf-contracts workflow_governance_and_shared_custom_hooks_roundtrip`
Expected: 编译失败，报错缺少 `ReminderTrigger`、`session_reminders`、`forbidden_write_paths` 与 `custom_hooks` 字段。

- [ ] **Step 3: 在 `crates/zf-contracts/src/dsl.rs` 实现最小完整改动**

1. 在 `WorkflowSpec` 附近新增 `ReminderTrigger` 与 `SessionReminderSpec`，并在 `WorkflowSpec` 增加 `#[serde(default)] pub session_reminders: Vec<SessionReminderSpec>`：

```rust
/// 工作流声明式会话提醒的触发时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderTrigger {
    /// 启动与恢复（startup / compact / clear / resume）均注入
    #[default]
    Always,
    /// 仅上下文压缩 / 清空 / 跨会话恢复时注入
    RecoveryOnly,
}

/// 工作流级声明式会话提醒（由 `SessionStart` Hook 通用过滤并渲染）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReminderSpec {
    #[serde(default)]
    pub title: Option<String>,
    pub content: String,
    #[serde(default)]
    pub when: ReminderTrigger,
    /// 空表示全角色；非空时仅允许 `"executor"` / `"orchestrator"`
    #[serde(default)]
    pub roles: Vec<String>,
    /// 空表示全节点；非空时匹配精确 `node_key` 或末段 `node_id`
    #[serde(default)]
    pub nodes: Vec<String>,
}
```

2. 在 `SharedConfig` 增加 `#[serde(default)] pub custom_hooks: Vec<AgentHookConfig>`；在 `NodeSpec` 增加 `#[serde(default)] pub custom_hooks: Vec<AgentHookConfig>`（并同步更新 `make_control_node` 初始化为 `Vec::new()`）。
3. 在 `SecurityFloor` 增加 `#[serde(default)] pub forbidden_write_paths: Vec<String>`（`Default` 初始化为 `Vec::new()`）。
4. 新增校验函数并在 `validate_workflow` 与 `validate_node` 调用：

```rust
/// 校验工作流声明的禁止写入路径：必须是安全相对路径且至少包含 1 个有效路径段（禁止 `"."`）。
pub fn validate_forbidden_write_path(raw: &str) -> Result<(), DslError> {
    let trimmed = raw.trim();
    validate_safe_rel_path(trimmed)?;
    let has_normal = Path::new(&trimmed.replace('\\', "/"))
        .components()
        .any(|c| matches!(c, std::path::Component::Normal(_)));
    if !has_normal {
        return Err(DslError::UnsafePath(raw.to_string()));
    }
    Ok(())
}

fn validate_custom_hooks(scope: &str, hooks: &[AgentHookConfig]) -> Result<(), DslError> {
    for h in hooks {
        if !h.enabled || h.kind != crate::agent::AgentHookKind::Command {
            continue;
        }
        if h.id.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: "自定义 Hook 的 id 不能为空".into(),
            });
        }
        if h.command.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("自定义 Hook `{}` 的 command 不能为空", h.id),
            });
        }
        let ev = h.event.trim();
        if !ev.is_empty()
            && !matches!(
                ev,
                "PreToolUse" | "PostToolUse" | "SessionStart" | "PreCompact" | "Stop"
            )
        {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("自定义 Hook `{}` 的事件 `{ev}` 非法", h.id),
            });
        }
    }
    Ok(())
}

fn validate_session_reminders(reminders: &[SessionReminderSpec]) -> Result<(), DslError> {
    for (idx, rem) in reminders.iter().enumerate() {
        if rem.content.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: format!("session_reminders[{idx}]"),
                reason: "会话提醒正文 content 不能为空".into(),
            });
        }
        for role in &rem.roles {
            let norm = role.trim().to_ascii_lowercase();
            if norm != "executor" && norm != "orchestrator" {
                return Err(DslError::InvalidWorkflowStructure {
                    scope: format!("session_reminders[{idx}]"),
                    reason: format!("会话提醒 roles 仅允许 executor 或 orchestrator，实际为 `{role}`"),
                });
            }
        }
        for n in &rem.nodes {
            if n.trim().is_empty() {
                return Err(DslError::InvalidWorkflowStructure {
                    scope: format!("session_reminders[{idx}]"),
                    reason: "会话提醒 nodes 中不可包含空节点 ID".into(),
                });
            }
        }
    }
    Ok(())
}
```

在 `validate_workflow` 中调用：
```rust
    for forbidden in &wf.security_floor.forbidden_write_paths {
        validate_forbidden_write_path(forbidden)?;
    }
    validate_session_reminders(&wf.session_reminders)?;
    validate_custom_hooks("workflow.shared", &wf.shared.custom_hooks)?;
```
在 `validate_node` 中调用：
```rust
    validate_custom_hooks(&format!("node.{}", node.id), &node.custom_hooks)?;
```

5. 在 `resolve_merged_execution_config` 中实现 `custom_hooks` 多层按 `id` 覆盖合并（替换原先只读 `agent_layer` 的逻辑）：

```rust
    let mut custom_hooks: Vec<AgentHookConfig> = Vec::new();
    let mut merge_custom_hooks = |items: &[AgentHookConfig]| {
        for h in items {
            let clean_id = h.id.trim();
            if !clean_id.is_empty() {
                if let Some(pos) = custom_hooks.iter().position(|x| x.id.trim() == clean_id) {
                    custom_hooks[pos] = h.clone();
                    continue;
                }
            }
            custom_hooks.push(h.clone());
        }
    };
    merge_custom_hooks(&wf.shared.custom_hooks);
    merge_custom_hooks(&node.custom_hooks);
    if let Some(a) = agent_layer {
        merge_custom_hooks(&a.custom_hooks);
    }
```

6. 检查整个 workspace 中构造 `NodeSpec` / `WorkflowSpec` / `SecurityFloor` / `SharedConfig` 字面量的地方，若有非 `..Default::default()` 构造则同步补全字段默认值（使用 `cargo check --workspace --tests` 一次性发现）。

- [ ] **Step 4: 运行测试与全仓编译检查确认通过**

Run: `cargo test -p zf-contracts && cargo check --workspace --tests`
Expected: `zf-contracts` 全部单测通过（含新增 3 个测试），全 workspace 编译 0 errors / 0 warnings。

- [ ] **Step 5: 提交**

```bash
git add crates/zf-contracts/src/dsl.rs
git commit -m "feat(contracts): 扩展工作流级 custom_hooks、session_reminders 与 forbidden_write_paths"
```
（若全仓有其他测试夹具补充了新字段，一并 `git add`。）

---

### Task 2: `PreToolUse` 通用工作流写路径护栏（`hook_rules.rs`）

**Files:**
- Modify: `crates/zf-contracts/src/hook_rules.rs:72-186`
- Modify: `crates/zf-contracts/src/hook_rules.rs:494-718`
- Test: `crates/zf-contracts/src/hook_rules.rs`（文件末尾 `mod tests`）

**Interfaces:**
- Consumes: `PreToolRuleOptions`, `PreToolVerdict`
- Produces:
  - `PreToolRuleOptions.forbidden_write_paths: Vec<String>`
  - `pub fn file_tool_targets_rel_prefix(args_json: &str, workspace_root: Option<&Path>, rel_prefix: &str) -> bool`
  - `pub fn shell_mutates_rel_prefix(command: &str, rel_prefix: &str) -> bool`
  - `evaluate_pre_tool` 在步骤 4 之后执行步骤 4b 校验 `opts.forbidden_write_paths`

- [ ] **Step 1: 编写失败的单元测试（TDD 红灯）**

在 `crates/zf-contracts/src/hook_rules.rs` 的 `#[cfg(test)] mod tests` 末尾追加测试：

```rust
    #[test]
    fn forbidden_write_paths_blocks_writes_and_avoids_false_positives() {
        let ws = PathBuf::from("/tmp/zf-demo-ws");
        let opts = PreToolRuleOptions {
            workspace_root: Some(ws.clone()),
            forbidden_write_paths: vec!["docs/superpowers".into(), ".superpowers/".into()],
            ..Default::default()
        };

        // 1. 精确命中文件写工具（相对路径 & 绝对路径 & 子目录）
        assert!(matches!(
            evaluate_pre_tool(
                "Write",
                r#"{"file_path":"docs/superpowers/specs/design.md","content":"hello"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool(
                "Edit",
                r#"{"file_path":"/tmp/zf-demo-ws/.superpowers/state.json","new_string":"{}"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));

        // 2. 路径段边界防误杀：docs/superpowers-guide.md 必须放行
        assert_eq!(
            evaluate_pre_tool(
                "Write",
                r#"{"file_path":"docs/superpowers-guide.md","content":"docs/superpowers"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );

        // 3. 绝不扫描 content 正文：写入普通文件但正文包含禁止路径必须放行
        assert_eq!(
            evaluate_pre_tool(
                "Write",
                r#"{"file_path":"src/readme.md","content":"禁止写入 docs/superpowers 和 .superpowers"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );

        // 4. 工作区外暂存目录（如 $ZF_STAGE_DIR）放行
        assert_eq!(
            evaluate_pre_tool(
                "Write",
                r#"{"file_path":"/var/tmp/zf-stage-123/docs/superpowers/spec.md","content":"ok"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );

        // 5. 只读工具始终放行
        assert_eq!(
            evaluate_pre_tool(
                "Read",
                r#"{"file_path":"docs/superpowers/old.md"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );

        // 6. Shell 写/建目录/重定向/cd 拦截，只读查看放行
        assert!(matches!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"mkdir -p docs/superpowers/specs && echo hi > docs/superpowers/specs/a.md"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));
        assert!(matches!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"cd .superpowers && touch state.json"}"#,
                &opts
            ),
            PreToolVerdict::Deny(_)
        ));
        assert_eq!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"ls -la docs/superpowers && cat docs/superpowers/note.md"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );
        assert_eq!(
            evaluate_pre_tool(
                "Bash",
                r#"{"command":"cat << 'EOF' > /tmp/stage/out.md\n不要写 docs/superpowers\nEOF"}"#,
                &opts
            ),
            PreToolVerdict::Allow
        );
    }
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p zf-contracts forbidden_write_paths_blocks_writes_and_avoids_false_positives`
Expected: 编译失败，`PreToolRuleOptions` 缺少 `forbidden_write_paths` 字段。

- [ ] **Step 3: 实现通用受保护路径检测引擎**

在 `crates/zf-contracts/src/hook_rules.rs`：
1. `PreToolRuleOptions` 新增字段（`Default` 初始化为 `Vec::new()`）：
```rust
    /// 工作流声明的业务工作区内禁止写入/修改/删除的相对路径前缀清单。
    #[serde(default)]
    pub forbidden_write_paths: Vec<String>,
```
2. 新增路径段前缀规范化与文件工具匹配函数：
```rust
/// 规范化工作流声明的受保护相对路径前缀为小写段列表（去前导 `./` 与尾部 `/`）。
fn normalize_rel_prefix_segments(raw: &str) -> Option<Vec<String>> {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty() || norm.starts_with('/') || norm.contains(':') {
        return None;
    }
    let mut segs = Vec::new();
    for comp in Path::new(&norm).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(s) => segs.push(s.to_string_lossy().to_ascii_lowercase()),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if segs.is_empty() {
        None
    } else {
        Some(segs)
    }
}

/// 判断目标路径是否落在 `workspace_root/<rel_prefix>` 目录树内（严格按路径段边界匹配）。
pub fn path_str_targets_rel_prefix(
    raw: &str,
    workspace_root: Option<&Path>,
    rel_prefix: &str,
) -> bool {
    let Some(prefix_segs) = normalize_rel_prefix_segments(rel_prefix) else {
        return false;
    };
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return false;
    }
    let normalized_sep = trimmed.replace('\\', "/");
    let candidate = PathBuf::from(&normalized_sep);
    let rel_path = if candidate.is_absolute() {
        let Some(ws) = workspace_root else {
            return false;
        };
        let ws_norm = lexical_normalize(&PathBuf::from(ws.to_string_lossy().replace('\\', "/")));
        let full_norm = lexical_normalize(&candidate);
        match full_norm.strip_prefix(&ws_norm) {
            Ok(stripped) => stripped.to_path_buf(),
            Err(_) => return false,
        }
    } else {
        lexical_normalize(&candidate)
    };
    let target_segs: Vec<String> = rel_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    // 若规范化后逃逸出工作区（含 ParentDir），不属于工作区内目标
    if rel_path.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    target_segs.len() >= prefix_segs.len() && target_segs[..prefix_segs.len()] == prefix_segs[..]
}

/// 判断文件写/编辑工具的目标路径参数是否命中给定工作区相对路径前缀（不扫描正文）。
pub fn file_tool_targets_rel_prefix(
    args_json: &str,
    workspace_root: Option<&Path>,
    rel_prefix: &str,
) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(args_json) else {
        return path_str_targets_rel_prefix(args_json, workspace_root, rel_prefix);
    };
    collect_and_check_paths_with(&v, &|p| path_str_targets_rel_prefix(p, workspace_root, rel_prefix))
}
```
将现有 `collect_and_check_paths` 与 `patch_headers_target_zeroflow` 提取为接受闭包 `predicate: &dyn Fn(&str) -> bool` 的共享内部函数 `collect_and_check_paths_with` / `patch_headers_match`，`file_tool_targets_zeroflow` 与 `file_tool_targets_rel_prefix` 复用同一份零误杀提取逻辑。

3. 新增 `shell_mutates_rel_prefix(command: &str, rel_prefix: &str) -> bool`：
   - 先用 `normalize_rel_prefix_segments(rel_prefix)` 拼出标准小写前缀 `needle = segs.join("/")`；
   - 剥离 heredoc 正文（复用 `strip_heredoc_bodies`）；若 `exec_lower` 不包含 `needle`（将 `\` 转为 `/` 后检查），立即返回 `false`；
   - 定义 `token_targets_prefix(tok: &str, prefix_segs: &[String]) -> bool`：去除引号与前导 `./`，按 `/` 分段后检查精确前缀边界匹配（避免 `docs/superpowers-guide.md` 误命中 `docs/superpowers`），以及针对绝对路径尾部包含 `/<needle>` 或 `/<needle>/` 时检查；
   - 复用现有重定向检测、`split_shell_segments`、`cd`/`pushd` 追踪、`is_mutating_shell_cmd`、`is_script_write_invocation`、PowerShell `::write` 等判断逻辑。

4. 在 `evaluate_pre_tool` 步骤 4（`.zeroflow` 只读保护）之后、步骤 5（敏感凭证保护）之前加入：
```rust
    // 4b. 工作流声明的禁止写入路径护栏（security_floor.forbidden_write_paths）
    for forbidden in &opts.forbidden_write_paths {
        let clean_prefix = forbidden.trim();
        if clean_prefix.is_empty() {
            continue;
        }
        let hit = if is_shell_tool(trimmed_tool) {
            extract_shell_command(arguments_json)
                .is_some_and(|cmd| shell_mutates_rel_prefix(&cmd, clean_prefix))
        } else if is_file_mutation_tool(trimmed_tool) {
            file_tool_targets_rel_prefix(arguments_json, opts.workspace_root.as_deref(), clean_prefix)
        } else {
            false
        };
        if hit {
            return PreToolVerdict::Deny(format!(
                "工作流安全策略禁止向业务工作区路径 `{clean_prefix}` 写入或修改文件！请将中间产物写入 `$ZF_STAGE_DIR` 并通过 `zf artifact register` 正式登记。"
            ));
        }
    }
```

- [ ] **Step 4: 运行测试确认通过**

Run: `cargo test -p zf-contracts hook_rules`
Expected: `hook_rules` 全部既有测试与新增测试通过。

- [ ] **Step 5: 提交**

```bash
git add crates/zf-contracts/src/hook_rules.rs
git commit -m "feat(contracts): 在 PreToolUse 规则引擎支持工作流声明式 forbidden_write_paths"
```

---

### Task 3: 引擎 IPC 通用化 + `official-plugins/superpowers` 声明式迁回与 `brainstorm` 门禁加固

**Files:**
- Modify: `crates/zf-engine/src/ipc_handler.rs:1540-1605`
- Modify: `crates/zf-engine/src/ipc_handler.rs:1695-1790`
- Modify: `official-plugins/superpowers/workflow.zf.yaml:25-35`
- Modify: `official-plugins/superpowers/agents/architect-designer.md:13-25`
- Modify: `official-plugins/superpowers/skills/brainstorming/SKILL.md:1-35`
- Test: `crates/zf-engine/tests/v6_superpowers_rsi_e2e.rs`

**Interfaces:**
- Consumes: `WorkflowSpec.session_reminders`, `ReminderTrigger`, `SecurityFloor.forbidden_write_paths`, `PreToolRuleOptions.forbidden_write_paths`
- Produces:
  - `EngineIpcHandler::handle_hook_session_start` 完全通用化（零插件名硬编码）
  - `EngineIpcHandler::handle_hook_pre_tool_use` 强制执行 `wf.security_floor.forbidden_write_paths`

- [ ] **Step 1: 编写失败的集成测试（TDD 红灯）**

在 `crates/zf-engine/tests/v6_superpowers_rsi_e2e.rs` 末尾新增测试 `generic_workflow_session_reminders_and_forbidden_write_paths_e2e`：

```rust
#[tokio::test]
async fn generic_workflow_session_reminders_and_forbidden_write_paths_e2e() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, _store, _ws_root) = build_engine_isolated(dir.path(), "generic-gov");

    let custom_yaml = r#"
schema: zeroflow/v1
id: custom-team-flow
name: 通用团队交付流
version: 1.0.0
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/scratch
    - .team-cache
session_reminders:
  - title: 全局工程纪律
    when: always
    content: "所有中间草稿禁止落盘至 docs/scratch。"
  - title: 仅压缩恢复核对
    when: recovery_only
    roles: [executor]
    content: "压缩后务必先查 git status。"
  - title: 设计节点专属提醒
    when: always
    roles: [executor]
    nodes: [design]
    content: "先澄清再出方案。"
nodes:
  - id: design
    order: 1
    name: 架构设计
    kind: task
  - id: build
    order: 2
    name: 编码构建
    kind: task
    depends_on: [design]
"#;
    let flow_id = "generic-gov-001";
    engine
        .create_flow(CreateFlowRequest {
            flow_id: flow_id.into(),
            workspace_id: "generic-gov".into(),
            workflow_id: "custom-team-flow".into(),
            workflow_version: "1.0.0".into(),
            workflow_yaml: custom_yaml.into(),
            inputs: serde_json::json!({}),
            package_dir: None,
        })
        .unwrap();

    let handler = EngineIpcHandler { engine };
    let design_claims = RunTokenClaims {
        token_id: "tok-design".into(),
        role: RunRole::Executor,
        workspace_id: "generic-gov".into(),
        flow_id: flow_id.into(),
        node_key: Some("design".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: vec![],
        expires_at: Utc::now() + chrono::Duration::hours(1),
    };

    // 1. startup 下仅触发 always 且命中 design 节点；recovery_only 不触发
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookSessionStart {
                source: Some("startup".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(text.contains("设计节点专属提醒"));
            assert!(!text.contains("仅压缩恢复核对"));
            assert!(!text.contains("using-superpowers"));
        }
        other => panic!("unexpected startup response: {other:?}"),
    }

    // 2. compact 下在 build 节点触发 always + recovery_only，但不触发 design 专属提醒
    let mut build_claims = design_claims.clone();
    build_claims.node_key = Some("build".into());
    match handler
        .handle(
            &build_claims,
            IpcCommand::HookSessionStart {
                source: Some("compact".into()),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            let text = data["additional_context"].as_str().unwrap();
            assert!(text.contains("全局工程纪律"));
            assert!(text.contains("仅压缩恢复核对"));
            assert!(!text.contains("设计节点专属提醒"));
        }
        other => panic!("unexpected compact response: {other:?}"),
    }

    // 3. PreToolUse 拦截工作流声明的 forbidden_write_paths，放行正常业务路径
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreToolUse {
                tool_name: "Write".into(),
                arguments_json: r#"{"file_path":"docs/scratch/temp.md","content":"x"}"#.into(),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "deny");
            assert!(data["reason"].as_str().unwrap().contains("docs/scratch"));
        }
        other => panic!("unexpected pre-tool deny response: {other:?}"),
    }
    match handler
        .handle(
            &design_claims,
            IpcCommand::HookPreToolUse {
                tool_name: "Write".into(),
                arguments_json: r#"{"file_path":"docs/scratchpad.md","content":"ok"}"#.into(),
            },
        )
        .await
    {
        IpcResponse::Ok { data } => {
            assert_eq!(data["decision"], "allow");
        }
        other => panic!("unexpected pre-tool allow response: {other:?}"),
    }
}
```

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p zf-engine --test v6_superpowers_rsi_e2e generic_workflow_session_reminders_and_forbidden_write_paths_e2e`
Expected: FAIL（`additional_context` 不包含 `全局工程纪律`，`HookPreToolUse` 未拦截 `docs/scratch/temp.md`）。

- [ ] **Step 3: 改造 `crates/zf-engine/src/ipc_handler.rs`**

1. 在 `handle_hook_pre_tool_use` 补传 `forbidden_write_paths: floor.forbidden_write_paths` 到 `PreToolRuleOptions`。
2. 在 `handle_hook_session_start` 删除 `is_superpowers` 变量及 `if is_superpowers { ... }` 硬编码段，替换为通用渲染逻辑：

```rust
        // 2. 工作流声明式会话提醒（由 workflow.zf.yaml 的 session_reminders 通用驱动）
        if let Some(wf) = wf_opt.as_ref() {
            let current_role = match claims.role {
                zf_contracts::model::RunRole::Orchestrator => "orchestrator",
                _ => "executor",
            };
            let node_tail = node_key.rsplit('/').next().unwrap_or(node_key);
            for rem in &wf.session_reminders {
                if rem.when == zf_contracts::dsl::ReminderTrigger::RecoveryOnly && !is_recovery {
                    continue;
                }
                if !rem.roles.is_empty()
                    && !rem
                        .roles
                        .iter()
                        .any(|r| r.trim().eq_ignore_ascii_case(current_role))
                {
                    continue;
                }
                if !rem.nodes.is_empty()
                    && !rem.nodes.iter().any(|n| {
                        let clean = n.trim();
                        clean == node_key || clean == node_tail
                    })
                {
                    continue;
                }
                let heading = rem
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("工作流纪律提醒");
                lines.push(format!("\n## {heading}"));
                lines.push(rem.content.trim().to_string());
            }
        }
```

- [ ] **Step 4: 迁移纪律至 `official-plugins/superpowers` 并加固 `brainstorm` 强交互门禁**

1. 在 `official-plugins/superpowers/workflow.zf.yaml` 的 `security_floor` 下新增：
```yaml
  forbidden_write_paths:
    - docs/superpowers
    - .superpowers
```
并在 `security_floor` 之后、`nodes:` 之前新增：
```yaml
session_reminders:
  - title: Superpowers 技能触发纪律（using-superpowers）
    when: always
    content: >-
      只要某个 Skill 有 **1% 的可能** 适用当前任务，你**必须**先读取并遵循其完整 `SKILL.md`（压缩后绝不允许凭印象“我记得流程”而跳步或省略脚本/审查/验证）。所有中间产物写入 `$ZF_STAGE_DIR`，正式交付件通过 `zf artifact register` 登记；禁止在业务仓库新建 `docs/superpowers/` 或 `.superpowers/`。
  - title: 头脑风暴强交互门禁（brainstorm）
    when: always
    roles:
      - executor
    nodes:
      - brainstorm
    content: >-
      当前任务已由工作流显式路由至 `brainstorm` 节点，即视为人类明确要求开展头脑风暴。严禁触发原版技能中「信息看似完整或用户未主动要求可直接出设计」的捷径！在起草 `design-spec` 并调用 `zf_review_request` 之前，必须先通过 `zf_ask` 与用户完成至少一轮意图澄清及 2–3 套备选方案选型确认（除非用户在原始需求中显式声明「跳过头脑风暴直接出设计」）。
```

2. 更新 `official-plugins/superpowers/agents/architect-designer.md` 第 3 条核心纪律，明确强调 ZeroFlow `brainstorm` 节点强制先澄清再出设计：
```markdown
3. **ZeroFlow 节点强制先问门禁（禁止跳过头脑风暴）**：进入本节点即视为用户明确要求头脑风暴，**严禁**触发原版 `brainstorming` 技能中“信息看似足够或用户未主动提及头脑风暴即可直接产出设计”的捷径。你必须先读完 `intake.triage-brief` 与现状代码，再至少通过一轮 `zf_ask` 向用户对齐核心边界与 2–3 种真正不同的备选方案权衡（每次只问 1 个关键问题，收到退出码 `5` 立即结束回合等待回复）；仅当用户确认核心方向与推荐方案（或原始需求显式声明「跳过头脑风暴直接出规格」）后，方可撰写完整 `design-spec.md` 并发起 `zf_review_request`。若涉及界面布局或流程图且需要用户眼见确认，按 `visual-companion.md` 用 `bash "<Skill Directory>/scripts/start-server.sh"`（**不传 `--project-dir`**，自动落盘于 `$ZF_STAGE_DIR/brainstorm/`）展示原型。
```

3. 在 `official-plugins/superpowers/skills/brainstorming/SKILL.md` 紧接 `# 头脑风暴（Brainstorming）` 下方补充醒目的覆盖条款：
```markdown
> **ZeroFlow 节点模式覆盖条款（最高优先级）**：当你在 ZeroFlow 工作流的 `brainstorm` 节点中执行本技能时，系统路由至本节点即等同于「人类伙伴主动要求开展头脑风暴」。下文「所有关键信息已给出直接动手」与「他们没有主动要求时直接出完整设计」两项捷径**一律禁用**——你必须先阅读 `intake.triage-brief` 与现状代码，再经 `zf_ask` 与用户完成关键决策澄清及多方案选型确认，获得明确反馈后再落盘 `design-spec.md` 并调用 `zf_review_request`（仅当用户在原始需求中显式说明「跳过头脑风暴直接出规格」时例外）。
```

- [ ] **Step 5: 运行引擎全套测试与内置校验测试确认通过**

Run: `cargo test -p zf-engine --test v6_superpowers_rsi_e2e && cargo test -p zf-contracts --test builtins_validation`
Expected: `v6_superpowers_rsi_e2e`（含原有 `using-superpowers` 断言与新增通用治理 E2E）及 `builtins_validation` 100% PASS。

- [ ] **Step 6: 提交**

```bash
git add crates/zf-engine/src/ipc_handler.rs crates/zf-engine/tests/v6_superpowers_rsi_e2e.rs official-plugins/superpowers/workflow.zf.yaml official-plugins/superpowers/agents/architect-designer.md official-plugins/superpowers/skills/brainstorming/SKILL.md
git commit -m "feat(engine): 移除 SessionStart 硬编码并迁回 superpowers 声明式治理与 brainstorm 门禁"
```

---

### Task 4: 后端工作台与市场元数据化（去除 ID/前缀写死）

**Files:**
- Modify: `crates/zf-workbench/src/service.rs:3885-3907`
- Modify: `crates/zf-workbench/src/service.rs:4170-4176`
- Modify: `crates/zf-workbench/src/service.rs:5738-5750`
- Modify: `crates/zf-workbench/src/service.rs:6297-6302`
- Modify: `crates/zf-workbench/src/state.rs:899-916`
- Modify: `crates/zf-workbench/src/state.rs:1333-1380`
- Modify: `crates/zf-market/src/lib.rs:1710-1745`
- Test: `crates/zf-workbench/src/service.rs` & `crates/zf-workbench/src/state.rs`

**Interfaces:**
- Consumes: `CatalogEntry.tags`, `CatalogEntry.archive_rel_path`, `WorkflowPackageManifest.tags`, `Store::get_asset_plugin`
- Produces:
  - `pub fn parse_skill_frontmatter_tags(content: &str) -> Vec<String>`（`crates/zf-workbench/src/state.rs`）
  - 零 ID 硬编码的 `is_builtin_catalog_entry`、`is_builtin_workflow_id`、`resolve_package_for_studio`
  - 动态扫描 `official-plugins/*` 的市场集成测试

- [ ] **Step 1: 编写失败的单元测试（TDD 红灯）**

1. 在 `crates/zf-workbench/src/state.rs` 末尾测试模块（如无 `#[cfg(test)] mod tests` 则新增）添加：
```rust
#[cfg(test)]
mod tag_tests {
    use super::*;

    #[test]
    fn parse_skill_frontmatter_tags_supports_yaml_list_and_inline_and_default() {
        let with_list = "---\nname: demo\ntags:\n  - protocol\n  - audit\n---\n# Demo\n";
        assert_eq!(
            parse_skill_frontmatter_tags(with_list),
            vec!["builtin", "protocol", "audit"]
        );

        let with_inline = "---\nname: demo\ntags: [governance, security]\n---\nBody\n";
        assert_eq!(
            parse_skill_frontmatter_tags(with_inline),
            vec!["builtin", "governance", "security"]
        );

        let without_tags = "---\nname: zf-core\ndescription: core\n---\nBody\n";
        assert_eq!(
            parse_skill_frontmatter_tags(without_tags),
            vec!["builtin", "protocol"]
        );
    }
}
```

2. 在 `crates/zf-workbench/src/service.rs` 末尾 `#[cfg(test)] mod tests` 新增测试：
   - 验证 `is_builtin_catalog_entry` 对 `id = "superpowers"` 但无 `builtin`/`official` 标签且 `archive_rel_path = "local/x.zfw"` 的普通条目返回 `false`，而对任意 `id = "acme-pack"` 且 `tags = ["official"]` 的条目返回 `true`；
   - 验证含工作流级 `shared.skills` / `shared.mcp` / `shared.custom_hooks`、`session_reminders` 与 `security_floor.forbidden_write_paths` 的自定义工作流通过 `svc_market_publish_from_yaml` 发布后再经 `svc_market_get_yaml` 读回完整无损。

```rust
    #[test]
    fn builtin_catalog_detection_is_metadata_driven_not_id_hardcoded() {
        let custom_named_sp = CatalogEntry {
            id: "superpowers".into(),
            name: "Custom".into(),
            version: "1.0.0".into(),
            publisher: "local".into(),
            description: String::new(),
            tags: vec!["custom".into()],
            archive_rel_path: "local/superpowers-1.0.0.zfw".into(),
            blake3: "abc".into(),
            source_kind: None,
            plugin_id: None,
            plugin_name: None,
            namespace: None,
            readonly: None,
            workflow_ids: Vec::new(),
        };
        assert!(!is_builtin_catalog_entry(&custom_named_sp));

        let generic_official = CatalogEntry {
            id: "acme-flow".into(),
            tags: vec!["official".into()],
            ..custom_named_sp.clone()
        };
        assert!(is_builtin_catalog_entry(&generic_official));

        let generic_builtin_path = CatalogEntry {
            id: "other-flow".into(),
            tags: vec![],
            archive_rel_path: "builtins/workflows/other-flow.zfw".into(),
            ..custom_named_sp
        };
        assert!(is_builtin_catalog_entry(&generic_builtin_path));
    }

    #[test]
    fn publish_custom_workflow_preserves_shared_config_and_governance_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("ZeroFlow root")
            .to_path_buf();
        let state = WorkbenchState::open_with_roots(dir.path().to_path_buf(), root).unwrap();

        let yaml = r#"
schema: zeroflow/v1
id: custom-shared-flow
name: 共享配置测试流
version: 1.0.0
shared:
  skills:
    - zf-core
  custom_hooks:
    - id: wf-post-check
      kind: command
      event: PostToolUse
      matcher: Write
      command: "echo ok"
      timeout_ms: 5000
      enabled: true
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/tmp-drafts
session_reminders:
  - title: 测试纪律
    when: recovery_only
    content: "压缩恢复后核查账本。"
nodes:
  - id: work
    order: 1
    name: 执行
"#;
        let published = state
            .svc_market_publish_from_yaml(MarketPublishParams {
                id: "custom-shared-flow",
                name: "共享配置测试流",
                version: "1.0.0",
                description: "测试工作流级共享配置无损发布",
                tags: vec!["custom".into()],
                workflow_yaml: yaml,
                layout_json: None,
            })
            .unwrap();
        assert_eq!(published.id, "custom-shared-flow");

        let reloaded = state
            .svc_market_get_yaml("custom-shared-flow", Some("1.0.0"))
            .unwrap();
        let wf = zf_contracts::dsl::parse_workflow_yaml(&reloaded).unwrap();
        assert_eq!(wf.shared.custom_hooks.len(), 1);
        assert_eq!(wf.shared.custom_hooks[0].id, "wf-post-check");
        assert_eq!(wf.security_floor.forbidden_write_paths, vec!["docs/tmp-drafts"]);
        assert_eq!(wf.session_reminders.len(), 1);
    }
```

（若 `CatalogEntry` 字段与上述略有出入，以 `crates/zf-market/src/lib.rs` 实际 `CatalogEntry` 结构体定义为准补全或裁剪字段。）

- [ ] **Step 2: 运行测试确认失败**

Run: `cargo test -p zf-workbench builtin_catalog_detection_is_metadata_driven_not_id_hardcoded`
Expected: FAIL（当前 `is_builtin_catalog_entry` 硬编码 `|| entry.id == "superpowers"` 导致第一个断言失败，且 `parse_skill_frontmatter_tags` 尚未定义）。

- [ ] **Step 3: 实现后端去硬编码与市场测试泛化**

1. `crates/zf-workbench/src/service.rs`：
   - L3890 (`is_builtin_workflow_id`)：删除 `if clean == "superpowers" { return Ok(true); }`；
   - L4172 (`stage_publish_assets`)：将注释 `// 回退官方插件目录或已安装插件目录中同名技能（如 sp-*）` 改为 `// 回退官方插件目录中同名技能`；
   - L5748 (`resolve_package_for_studio`)：删除 `|| manifest.id == "superpowers"`；
   - L6300 (`is_builtin_catalog_entry`)：删除 `|| entry.id == "superpowers"`。
2. `crates/zf-workbench/src/state.rs`：
   - 新增 `pub fn parse_skill_frontmatter_tags(content: &str) -> Vec<String>`（支持 YAML frontmatter 中的 `tags: [a, b]`、`tags: a, b` 与多行 `- a` 列表；解析为空时回退 `vec!["builtin", "protocol"]`；非空时保证 `"builtin"` 居首并去重）；
   - 将 L901–905 的 `if id.starts_with("sp-") { ... }` 替换为 `let tags = parse_skill_frontmatter_tags(&effective_content);`。
3. `crates/zf-market/src/lib.rs`（L1711–1739）：
   - 将 `official_plugins_validate_pack_and_install_persistently` 改为扫描 `root.join("official-plugins")` 下全部含 `zfw.toml` 的目录并按目录名排序循环校验、打包、发布与持久化安装，断言扫描结果 `!plugin_dirs.is_empty()`。

- [ ] **Step 4: 运行 `zf-workbench` 与 `zf-market` 全量测试**

Run: `cargo test -p zf-market && cargo test -p zf-workbench`
Expected: 全部测试 PASS，0 warnings。

- [ ] **Step 5: 提交**

```bash
git add crates/zf-workbench/src/service.rs crates/zf-workbench/src/state.rs crates/zf-market/src/lib.rs
git commit -m "refactor(workbench,market): 去除内置/只读插件 ID 硬编码并泛化官方插件测试"
```

---

### Task 5: 核心内置资产、引擎注释与前端占位符去污染

**Files:**
- Modify: `builtins/agents/worker.md:10-20`
- Modify: `builtins/skills/zf-core/SKILL.md:70-85,140-165`
- Modify: `builtins/skills/zf-orchestrator/references/loop-and-recovery.md:1-15`
- Modify: `crates/zf-engine/src/rsi.rs:1-12`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs:2788-2796,8304-8312`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx:2772-2780`
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx:2285-2295`

**Interfaces:**
- Consumes: Task 3 已将 `docs/superpowers` / `.superpowers` 约束迁入 `official-plugins/superpowers/workflow.zf.yaml`
- Produces: 100% 领域中立的核心内置资产、引擎注释与前端占位符

- [ ] **Step 1: 清理内置核心资产中的特定插件污染**

1. `builtins/agents/worker.md`（L16）：去除 `docs/superpowers/` 与 `.superpowers/` 点名，改为：
   `所有中间草稿与临时说明一律写入 \`$ZF_STAGE_DIR\`，正式交付件通过 \`zf artifact register\` 登记进金库；严禁在业务仓库新建未声明的草稿目录或工作流私有状态目录。`
2. `builtins/skills/zf-core/SKILL.md`（L75、L145、L157）：将 3 处 `docs/superpowers/` / `.superpowers/` 替换为通用规则，并注明若工作流声明了 `security_floor.forbidden_write_paths`，`PreToolUse` Hook 将自动拦截写入。
3. `builtins/skills/zf-orchestrator/references/loop-and-recovery.md`（L9）：将 `## 2. 分轮次返工升级（借鉴 Superpowers \`fix-loop\`）` 改为 `## 2. 分轮次返工升级（有界修复循环）`。

- [ ] **Step 2: 清理引擎代码注释与前端占位符**

1. `crates/zf-engine/src/rsi.rs`（L7）：将 `//! - **Superpowers \`diagnosing-superpowers\`**：7 维度确定性轨迹分析，强制 \`span:\`/\`event:\`/\`thread:\`/\`node:\` 证据引用。` 改为 `//! - **7 维度确定性轨迹诊断**：基于执行链路日志做结构化根因分析，强制 \`span:\`/\`event:\`/\`thread:\`/\`node:\` 证据引用。`。
2. `crates/zf-orchestrator/src/orchestrator.rs`：
   - L2791：`// Loop 工程升级策略（有界修复循环）：`
   - L8306：`// L1 渐进披露：收集插件包与共享池中未直接绑定到当前节点的扩展技能索引（仅 id + CSO description + 路径）`
3. `apps/desktop/src/views/FlowDetailView.tsx`（L2776）：`placeholder="superpowers-playbook"` → `placeholder="my-delivery-playbook"`。
4. `apps/desktop/src/views/WorkflowStudioView.tsx`（L2289）：`placeholder="例如：Superpowers 工程研发交付流 (自定义)"` → `placeholder="例如：标准工程研发交付流 (自定义)"`。

- [ ] **Step 3: 验证核心资产测试与反回归扫描**

Run: `cargo test -p zf-contracts --test builtins_validation && git grep -n -i "superpowers" -- builtins/ crates/zf-engine/src/ crates/zf-orchestrator/src/ crates/zf-workbench/src/ apps/desktop/src/views/ || echo "CLEAN"`
Expected: `builtins_validation` PASS，且上述目录 `git grep` 无任何输出（打印 `CLEAN`）。

- [ ] **Step 4: 提交**

```bash
git add builtins/agents/worker.md builtins/skills/zf-core/SKILL.md builtins/skills/zf-orchestrator/references/loop-and-recovery.md crates/zf-engine/src/rsi.rs crates/zf-orchestrator/src/orchestrator.rs apps/desktop/src/views/FlowDetailView.tsx apps/desktop/src/views/WorkflowStudioView.tsx
git commit -m "chore: 清理核心内置资产、引擎注释与前端占位符中的特定插件引用"
```

---

### Task 6: 前端工作流模型强类型化与 Mock 后端元数据化

**Files:**
- Modify: `apps/desktop/src/components/studio/studioModel.ts:15-136`
- Modify: `apps/desktop/src/components/studio/studioModel.ts:187-233`
- Modify: `apps/desktop/src/components/studio/studioModel.ts:358-420`
- Modify: `apps/desktop/src/components/studio/studioModel.ts:603-707`
- Modify: `apps/desktop/src/components/studio/studioModel.ts:729-765`
- Modify: `apps/desktop/src/preview/mockBackend.ts:135-180,1400-1427,2888-2943,3689-3715,3918-3965`

**Interfaces:**
- Consumes: `AgentHookConfig`（来自 `apps/desktop/src/types.ts`）
- Produces:
  - `export type StudioReminderTrigger = "always" | "recovery_only"`
  - `export interface StudioSessionReminder { title?: string; content: string; when?: StudioReminderTrigger; roles?: string[]; nodes?: string[] }`
  - `export interface StudioSharedConfig { runtime?: string; model?: string; reasoning_effort?: string; skills?: string[]; mcp?: string[]; hooks?: string[]; custom_hooks?: AgentHookConfig[]; env?: Record<string, string> }`
  - `StudioSecurityFloor` 新增 `protect_secrets?: boolean` 与 `forbidden_write_paths?: string[]`
  - `StudioNodeData` 新增 `custom_hooks?: AgentHookConfig[]`
  - `StudioWorkflowDoc` 更新 `shared?: StudioSharedConfig` 并新增 `session_reminders?: StudioSessionReminder[]`
  - 零 ID 硬编码的 `isBuiltinWorkflowEntry` / `isBuiltinWorkflowId` 与 `mockBackend.ts` 元数据判定 `isMockReadonlyWorkflow`

- [ ] **Step 1: 更新 `studioModel.ts` 类型定义、无损清理与校验**

1. 从 `../../types` 导入 `AgentHookConfig`。
2. 扩展接口：
```ts
export type StudioReminderTrigger = "always" | "recovery_only";

export interface StudioSessionReminder {
  title?: string;
  content: string;
  when?: StudioReminderTrigger;
  roles?: string[];
  nodes?: string[];
}

export interface StudioSharedConfig {
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  mcp?: string[];
  hooks?: string[];
  custom_hooks?: AgentHookConfig[];
  env?: Record<string, string>;
  // 历史废弃字段（仅用于加载后清理剥离）
  cli?: string[];
}

export interface StudioSecurityFloor {
  readonly_zeroflow?: boolean;
  disallow_native_subagent?: boolean;
  disallow_native_ask?: boolean;
  allow_orchestrator_patch?: boolean;
  require_approval_for_patch?: boolean;
  protect_secrets?: boolean;
  forbidden_write_paths?: string[];
}
```
在 `StudioNodeData` 补充 `custom_hooks?: AgentHookConfig[];`；在 `StudioWorkflowDoc` 将 `shared` 改为 `shared?: StudioSharedConfig;` 并新增 `session_reminders?: StudioSessionReminder[];`。

3. 移除两处 ID 硬编码：
   - `isBuiltinWorkflowEntry`（L192）：删除 `entry.id === "superpowers" ||`；
   - `isBuiltinWorkflowId`（L206）：将 `if (clean === "superpowers" || clean.includes(":"))` 改为 `if (clean.includes(":"))`。

4. 新增 `sanitizeCustomHooks(items?: AgentHookConfig[]): AgentHookConfig[]` 与 `sanitizeSharedConfig(shared?: StudioSharedConfig)`：
   - 清理去重 `shared.skills`、`shared.mcp`、`shared.hooks`；保留规范化后的 `shared.custom_hooks`（保留 `id`、`kind`、`event`、`matcher`、`command`、`timeout_ms`、`enabled`）、`runtime`、`model`、`reasoning_effort`、`env`，继续剥离 `cli`；
   - 在 `sanitizeNodeRecursive` 中同步保留 `node.custom_hooks`；
   - 在 `sanitizeWorkflowDoc` 中保留并规范化 `session_reminders`（去除 `content` 空白项，规范 `when` / `title` / `roles` / `nodes`）；
   - 修正 `security_floor` 规范化逻辑：保留 `protect_secrets`（默认 `true`）与去重后的 `forbidden_write_paths`，仅当 `disallow_native_subagent === false && allow_orchestrator_patch === false && require_approval_for_patch === true && protect_secrets === true && forbidden_write_paths.length === 0` 时省略 `security_floor`。

5. 在 `lintWorkflowDoc` 顶层校验中新增：
   - `doc.security_floor?.forbidden_write_paths` 每项需满足 `isValidSafeRelPath(p)` 且去除 `./` 后非空非 `.`；
   - `doc.session_reminders` 每条 `content.trim()` 非空；
   - `doc.shared?.custom_hooks` 启用且 `kind === "command"` 的条目 `command.trim()` 非空。

- [ ] **Step 2: 改造 `mockBackend.ts` 去除全部 ID 硬编码并补全演示样例**

1. 提取模块内统一辅助函数：
```ts
function isMockReadonlyWorkflow(id: string): boolean {
  const clean = id.trim();
  if (!clean) return false;
  if (clean.includes(":")) return true;
  if (state.market.some(
    (m) =>
      m.id === clean &&
      (m.tags.includes("builtin") ||
        m.tags.includes("official") ||
        m.archive_rel_path.startsWith("builtins/"))
  )) {
    return true;
  }
  return false;
}
```
2. 替换 L2898 (`marketPublishFromYaml`)、L2933 (`marketDeleteWorkflow`)、L3690 (`marketListPackageFiles`)、L3708 (`marketReadPackageFile`)、L3945–3956 (`assetMarketCatalog`) 中全部 `=== "superpowers"` 硬编码，改为基于 `isMockReadonlyWorkflow` 与 `plugins.find((p) => p.plugin_id === m.id)` 元数据推导。
3. 在 `SAMPLE_YAML_FEATURE` 顶层 `security_floor` 补充 `forbidden_write_paths` 及 `session_reminders`（与真实 `official-plugins/superpowers/workflow.zf.yaml` 保持一致）。
4. 在 `state.market` 与 `state.marketYamls` 新增 1 条可编辑自定义工作流样例 `standard-delivery`（`tags: ["custom", "sdlc"]`、`archive_rel_path: "local/standard-delivery-1.0.0.zfw"`），其 YAML 包含 `shared`（示例 `skills` / `mcp` / `custom_hooks`）、`session_reminders` 与 `security_floor.forbidden_write_paths`，便于浏览器预览态实时编辑验证。

- [ ] **Step 3: 类型检查与代码扫描验证**

Run: `cd apps/desktop && npx tsc --noEmit && git grep -n "superpowers" src/components/studio/studioModel.ts || echo "STUDIO_MODEL_CLEAN"`
Expected: `tsc --noEmit` 0 errors，`studioModel.ts` 无任何 `superpowers` 字样。

- [ ] **Step 4: 提交**

```bash
git add apps/desktop/src/components/studio/studioModel.ts apps/desktop/src/preview/mockBackend.ts
git commit -m "refactor(desktop): 工作流模型强类型化与元数据驱动只读判定"
```

---

### Task 7: 编排工坊工作流级 Skills / MCP / Hooks 与治理配置 UI + 全栈与浏览器验收

**Files:**
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx:2100-2116`
- Modify: `apps/desktop/src/components/studio/WorkflowInspectorPanel.tsx:1-576`

**Interfaces:**
- Consumes: `StudioSharedConfig`, `StudioSessionReminder`, `StudioSecurityFloor`, `AssetPickerList`, `SharedSkill`, `SharedMcpServer`, `AgentHookConfig`
- Produces: 完整的编排工坊工作流级配置体验（Skills、MCP、自定义 Hooks、会话恢复提醒、安全策略 `protect_secrets` 与 `forbidden_write_paths`）与无损 YAML 双向同步

- [ ] **Step 1: 在 `WorkflowStudioView.tsx` 透传 `sharedSkills` 与 `sharedMcps`**

在 `<WorkflowInspectorPanel />` 调用处补充 props：
```tsx
                  <WorkflowInspectorPanel
                    doc={doc}
                    agents={agents}
                    runtimeConfigs={runtimeConfigs}
                    sharedSkills={sharedSkills}
                    sharedMcps={sharedMcps}
                    isBuiltinWorkflow={isCurrentBuiltin}
                    readOnly={isCurrentBuiltin}
                    pluginLabel={currentPluginLabel}
                    onRequestFork={() => {
                      if (doc) openRenamePublishModal(doc);
                    }}
                    onUpdateDoc={updateDoc}
                  />
```

- [ ] **Step 2: 在 `WorkflowInspectorPanel.tsx` 实现工作流级共享配置、恢复提醒与安全策略扩展**

严格遵守 `AGENTS.md`（全部 Hooks 置于组件顶部、零硬编码色值、纯 `lucide-react` 图标、无 Emoji、字号 ≥ `11px`、纯图标按钮带 `title` 与 `aria-label`、复用 `StudioSection` / `AssetPickerList` / `Select` / `Input` / `Textarea` / `SwitchRow` / `Button`）：

1. 扩展 `Props` 新增可选 `sharedSkills?: SharedSkill[]` 与 `sharedMcps?: SharedMcpServer[]`。
2. 使用 `useMemo` 构造：
   - `skillPickerItems`：过滤 Core 强制技能（`zf-core`、`zf-orchestrator`、`zf-workflow-studio`），映射为 `AssetPickerItem[]`；
   - `mcpPickerItems`：过滤内置 MCP（`zeroflow-ui`、`zeroflow-core`），映射为 `AssetPickerItem[]`。
3. 顶部集中声明全部状态 Hook：
   - `expandedKey`（已有，用于输入参数展开）；
   - `expandedReminderIdx`（用于恢复提醒项展开）；
   - `criteriaDraft`（已有）；
   - `forbiddenPathsDraft`（本地草稿态 + `useEffect` 按 `doc.id` 及序列化值同步，避免多行输入光标跳动）。
4. 新增 **「工作流共享配置」** `<StudioSection>`（徽标显示 `sharedSkillsCount + sharedMcpsCount + sharedHooksCount`，默认当总数为正时展开）：
   - **共享 Skills**：`<Field label="共享 Skills" hint="全流程所有节点与编排角色自动继承">` 内嵌 `<AssetPickerList />`；
   - **共享 MCP 服务**：`<Field label="共享 MCP 服务" hint="全流程统一挂载的外部 MCP 工具">` 内嵌 `<AssetPickerList />`；
   - **工作流级 Hooks**：展示静默说明「内核安全与恢复 Hook 由运行时自动启用」，右上角提供 `+ 添加` 按钮操作 `doc.shared.custom_hooks`；每条 Hook 卡片支持：
     - 启停开关（`enabled`）与删除按钮（带 `title="删除 Hook"` 与 `aria-label="删除 Hook"`）；
     - 事件选择（`<Select>`：`PreToolUse` / `PostToolUse` / `SessionStart` / `PreCompact` / `Stop`）；
     - `matcher`（如 `*`、`Write|Edit`、`Bash`）与可选 `timeout_ms`；
     - `command`（等宽字体输入）。
5. 新增 **「会话恢复提醒」** `<StudioSection>`（徽标显示提醒条数，右上角 `+ 添加`）：
   - 使用 `.zf-compact-list` / `.zf-compact-item` 折叠列表，每条展开可编辑：
     - 标题（可选，空时默认「工作流纪律提醒」）；
     - 触发时机（`<Select>`：`always` 始终生效 / `recovery_only` 仅压缩或恢复时）；
     - 适用角色（`<Select>`：`""` 全角色 / `"executor"` 仅执行节点 / `"orchestrator"` 仅编排器）；
     - 适用节点（逗号分隔，空表示全节点）；
     - 提醒正文（`<Textarea rows={3} />`）。
6. 扩展 **「安全策略」** `<StudioSection>`：
   - 在现有 3 个开关基础上新增「敏感凭证保护（禁止读取 `.env` / 私钥）」（绑定 `security_floor.protect_secrets`，默认 `true`）；
   - 新增 `<Field label="禁止写入路径" hint="每行一个相对工作区的路径前缀，由 PreToolUse Hook 自动拦截写入">` 内嵌等宽 `<Textarea rows={2} />`，双向同步 `doc.security_floor.forbidden_write_paths`；
   - 修正原有开关写入 `d.security_floor` 时保留 `protect_secrets` 与 `forbidden_write_paths`，绝不覆盖丢失。

- [ ] **Step 3: 运行前端类型检查、构建与全仓 Rust 校验**

Run:
```bash
cargo test --workspace && cargo check -p zf-workbench -p zeroflow-desktop && (cd apps/desktop && npx tsc --noEmit && npm run build)
```
Expected: Rust 全量单测与集成测试 0 failed，`cargo check` 0 errors / 0 warnings，`tsc --noEmit` 与 `vite build` 0 errors。

- [ ] **Step 4: 浏览器实景双模式核查（`http://localhost:1420`）**

启动桌面端 Vite 预览服务器，通过 `browser` 子代理在亮色与暗色两种模式下核查：
1. 进入「编排工坊」，打开官方只读工作流 `superpowers`：
   - 确认顶部只读提示清晰；
   - 展开「会话恢复提醒」与「安全策略」，确认只读展示出迁回的 2 条提醒与 `docs/superpowers` / `.superpowers` 禁写路径；
2. 切换到自定义可编辑工作流 `standard-delivery`：
   - 在「工作流共享配置」勾选 1 个共享 Skill、1 个共享 MCP、添加 1 条自定义 `PostToolUse` Hook；
   - 在「会话恢复提醒」新增 1 条提醒并在「安全策略」新增 1 条禁止写入路径；
   - 切换至 `YAML` 页签确认上述全部字段完整无损序列化，再切回「流程属性」确认双向同步正常；
3. 核查暗色/亮色对比度、无硬编码色值、无控制台 JS/React 报错、顶栏分割线与布局无错位。

- [ ] **Step 5: 提交**

```bash
git add apps/desktop/src/views/WorkflowStudioView.tsx apps/desktop/src/components/studio/WorkflowInspectorPanel.tsx
git commit -m "feat(studio): 新增工作流级 Skills/MCP/Hooks 与治理策略可视化配置"
```

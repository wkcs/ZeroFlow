# ZeroFlow 核心引擎去耦合、资产去污染与工作流级配置设计规格（子项目 2）

- **日期**：2026-12-27
- **状态**：待审阅
- **关联前序规格**：[2026-12-26-runtime-and-context-redesign-design.md](./2026-12-26-runtime-and-context-redesign-design.md)（子项目 1 已合入 `main`）
- **目标范围**：彻底消除 ZeroFlow 核心引擎、内置资产、后端工作台、市场测试与桌面端编排工坊中对特定工作流/插件（`superpowers` / `sp-*`）的硬编码耦合，建立通用声明式工作流治理机制（恢复提醒 + 写路径护栏）并完整补齐工作流级 `skills` / `mcp` / `hooks` / `custom_hooks` 全链路配置能力。

---

## 一、目标、非目标与设计原则

### 1.1 目标
1. **核心引擎零插件感知**：移除 `zf-engine` 对 `workflow_id == "superpowers"` 与 `using-superpowers` 的硬编码，改为由工作流 YAML（`zeroflow/v1`）声明式配置通用恢复提醒（`session_reminders`）与写路径护栏（`security_floor.forbidden_write_paths`）。
2. **工作流级能力全链路打通**：支持在工作流顶层 `shared` 统一配置共享 `skills`、`mcp`、`hooks` 与命令型 `custom_hooks`，从 DSL 解析、多层合并、`.zfw` 打包发布、运行时 Hook 裁剪到桌面端编排工坊可视化编辑全程贯通。
3. **只读与内置判定完全元数据化**：前后端所有内置/只读工作流与技能标签判定消除 `== "superpowers"` 和 `id.starts_with("sp-")` 写死，统一依赖 `tags`、`source_kind`、`archive_rel_path`、已注册 `asset_plugins` 表、`official-plugins/<id>/zfw.toml` 目录扫描与命名空间 `:`。
4. **核心内置资产与 UI 占位符去污染**：清除 `builtins/`、核心引擎注释与桌面端占位符中所有特定插件引用。
5. **官方插件自包含迁回与门禁加固**：将原引擎硬编码纪律迁回 `official-plugins/superpowers/workflow.zf.yaml`，并修复 `brainstorm` 节点因沿用原版技能“捷径条款”导致跳过澄清直接出设计规格的问题。

### 1.2 非目标
- 不重构已完成的子项目 1 运行时协议（`zeroflow:runtime@2.0.0`）、`zf-runtime-kit` 或 4 层 `context_assembler`。
- 不改变 `official-plugins/superpowers` 作为仓库内官方示例工作流插件的身份与目录布局，仅升级其声明式配置与门禁文案；`apps/desktop/src/preview/mockBackend.ts` 保留其作为 1 条带正规元数据的官方插件演示条目（所有判定逻辑全部元数据化）。
- 不为工作流节点侧额外开发全新节点级 `custom_hooks` 独立表单 UI（DSL `NodeSpec` 保持对称支持，桌面端 UI 聚焦工作流级 `WorkflowInspectorPanel`）。

---

## 二、DSL Schema 扩展与多层配置合并（`crates/zf-contracts`）

### 2.1 `SharedConfig` 与 `NodeSpec` 扩展（`crates/zf-contracts/src/dsl.rs`）
在已有 `SharedConfig` 与 `NodeSpec` 上补充命令型 Hook 声明，复用既有 `AgentHookConfig` 结构：

```rust
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub custom_hooks: Vec<AgentHookConfig>,
    #[serde(default)]
    pub cli: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}
```

- `NodeSpec` 同步新增 `#[serde(default)] pub custom_hooks: Vec<AgentHookConfig>`。
- **向后兼容**：所有新增字段均带 `#[serde(default)]`，存量 `.zf.yaml` 零破坏。

### 2.2 工作流级声明式恢复提醒 `session_reminders`
在 `WorkflowSpec` 顶层新增 `#[serde(default)] pub session_reminders: Vec<SessionReminderSpec>`：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderTrigger {
    /// 启动与恢复（startup / compact / clear / resume）均注入
    #[default]
    Always,
    /// 仅上下文恢复（compact / clear / resume）时注入
    RecoveryOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReminderSpec {
    #[serde(default)]
    pub title: Option<String>,
    pub content: String,
    #[serde(default)]
    pub when: ReminderTrigger,
    /// 空表示全角色；非空时仅允许 "executor" | "orchestrator"
    #[serde(default)]
    pub roles: Vec<String>,
    /// 空表示全节点；非空时匹配精确 node_key 或子图末段 node_id
    #[serde(default)]
    pub nodes: Vec<String>,
}
```

### 2.3 工作流级写路径护栏 `security_floor.forbidden_write_paths`
在 `SecurityFloor` 新增：

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityFloor {
    #[serde(default = "default_true")]
    pub readonly_zeroflow: bool,
    #[serde(default)]
    pub disallow_native_subagent: bool,
    #[serde(default = "default_true")]
    pub disallow_native_ask: bool,
    #[serde(default)]
    pub allow_orchestrator_patch: bool,
    #[serde(default = "default_true")]
    pub require_approval_for_patch: bool,
    #[serde(default = "default_true")]
    pub protect_secrets: bool,
    /// 工作流声明的业务工作区内禁止写入/修改/删除的相对路径前缀（如 `docs/superpowers`、`.superpowers`）
    #[serde(default)]
    pub forbidden_write_paths: Vec<String>,
}
```

### 2.4 DSL 静态校验（`validate_workflow`）
1. `security_floor.forbidden_write_paths`：逐项通过 `validate_forbidden_write_path` 校验——必须满足 `validate_safe_rel_path`，且规范化（去前导 `./` 与尾部 `/`）后必须至少包含 1 个 `Component::Normal`（禁止 `"."`、`"./"` 或空串，防止误锁整个工作区）。
2. `session_reminders`：每条 `content.trim()` 不得为空；`roles` 中每个元素（去空白转小写）只能是 `"executor"` 或 `"orchestrator"`；`nodes` 中元素不得为空白字符串。
3. `shared.custom_hooks` 与各节点 `custom_hooks`：对 `enabled == true` 且 `kind == Command` 的条目，校验 `id.trim()` 与 `command.trim()` 非空，且 `event`（若非空）必须属于 `PreToolUse` / `PostToolUse` / `SessionStart` / `PreCompact` / `Stop` 之一。
4. 校验失败返回明确 `DslError::InvalidWorkflowStructure` 或 `DslError::UnsafePath` 错误。

### 2.5 多层配置合并（`resolve_merged_execution_config`）
统一由 `zf_contracts::dsl::resolve_merged_execution_config` 计算顶层编排器、子编排器与执行节点的 `EffectiveNodeConfig`：
- `skills` / `mcp` / `hooks`：按 `Core 强制层 < Workspace < Workflow.shared < Node < Agent` 顺序去重追加。
- `custom_hooks`：按 `Workflow.shared.custom_hooks → Node.custom_hooks → Agent.custom_hooks` 顺序合并；**合并去重规则**：以非空 `id` 为键，后者覆盖前者并保持首次出现位置顺序（空 `id` 直接追加）。运行时再由 `exec_spec_builder::build_hook_specs` 依据 `RuntimeCapability.hooks` 与 `disable_native_stop_hook` 诚实裁剪下发。

---

## 三、引擎 Hook 治理通用化（`zf-contracts/hook_rules.rs` + `zf-engine/ipc_handler.rs`）

### 3.1 `PreToolUse` 写路径护栏（`crates/zf-contracts/src/hook_rules.rs`）
1. `PreToolRuleOptions` 新增 `#[serde(default)] pub forbidden_write_paths: Vec<String>`。
2. 抽取通用相对路径规范化函数 `normalize_protected_rel_prefix(raw: &str) -> Option<String>`：去除前导 `./`、替换 `\` 为 `/`、去尾部 `/`，拒绝空串、`.`、`..` 与绝对路径。
3. 泛化现有 `.zeroflow/` 写检测为通用保护路径检测：
   - **文件写/编辑工具（`is_file_mutation_tool` 且非 `READONLY_TOOLS`）**：沿用 `FILE_PATH_KEYS` 仅提取目标路径字段（绝不扫描文件内容），解析目标路径相对 `workspace_root` 的路径段序列；严格按**路径段边界前缀匹配**（如保护 `docs/superpowers` 时匹配 `docs/superpowers` 与 `docs/superpowers/a.md`，绝不误杀 `docs/superpowers-guide.md`）。当目标路径位于 `workspace_root` 之外（如系统临时目录或 `$ZF_STAGE_DIR`）时直接放行。
   - **Shell 工具（`is_shell_tool`）**：泛化现有 `shell_mutates_zeroflow` 为 `shell_mutates_protected_path(cmd, prefix)`，覆盖重定向（`>` / `>>` / `tee`）、文件/目录变更命令（`mkdir` / `touch` / `cp` / `mv` / `rm` / `ln` / `sed -i` / PowerShell `New-Item` / `Set-Content` 等）、`cd <prefix>` 后继写操作与内联脚本写；只读命令（`ls`/`cat`/`head`/`tail`/`grep`/`rg`/`find`/`stat`）及写入 `$ZF_STAGE_DIR` 始终放行。
   - **拒绝文案**：命中 `forbidden_write_paths` 某一项 `<prefix>` 时返回：
     `PreToolVerdict::Deny("工作流安全策略禁止向业务工作区路径 \`<prefix>\` 写入或修改文件！请将中间产物写入 \`$ZF_STAGE_DIR\` 并通过 \`zf artifact register\` 正式登记。")`。
4. `handle_hook_pre_tool_use`（`crates/zf-engine/src/ipc_handler.rs`）读取当前流程 `wf.security_floor.forbidden_write_paths` 填入 `PreToolRuleOptions`，拦截记录照常写入 `dev_trace_span`。

### 3.2 `SessionStart` 通用声明式重注入（`crates/zf-engine/src/ipc_handler.rs`）
- 彻底删除 `handle_hook_session_start` 中 `is_superpowers` 布尔判定与硬编码的 `## Superpowers 技能触发纪律（using-superpowers）` 文本块。
- 改为通用读取 `wf_opt.as_ref().map(|w| &w.session_reminders)`，对每条 `reminder` 依次执行过滤：
  1. **时机过滤**：`ReminderTrigger::RecoveryOnly` 仅在 `is_recovery == true`（`compact` / `clear` / `resume`）时保留；`Always` 恒保留；
  2. **角色过滤**：`roles` 为空则全角色保留；否则检查当前角色（`RunRole::Orchestrator` → `"orchestrator"`，其余 → `"executor"`）是否大小写不敏感匹配；
  3. **节点过滤**：`nodes` 为空则全节点保留；否则检查 `node_key` 精确相等或末段 `node_key.rsplit('/').next()` 匹配；
- 对命中的每条提醒，按 `\n## <title 或 "工作流纪律提醒">` + 正文追加至 `lines`，统一受既有 `char_budget`（startup `3200` / recovery `6000`）保护。

---

## 四、全仓只读与内置判定元数据化（去 ID 硬编码）

### 4.1 后端工作台（`crates/zf-workbench/src/service.rs` & `state.rs`）
1. **`is_builtin_catalog_entry(entry)`**（`service.rs`）：删除 `|| entry.id == "superpowers"`，仅判定：
   `entry.tags.iter().any(|t| t == "builtin" || t == "official") || entry.archive_rel_path.starts_with("builtins/")`。
2. **`is_builtin_workflow_id(&self, id)`**（`service.rs`）：删除 `if clean == "superpowers" { return Ok(true); }`，纯通过 `official-plugins/<clean>/zfw.toml` 文件存在检查、已注册 `asset_plugins`（`source == "official"`）或市场 `is_builtin_catalog_entry` 判定。
3. **`resolve_package_for_studio`**（`service.rs`）：删除 `|| manifest.id == "superpowers"`，仅依据 `is_registered_plugin || ns_opt.is_some() || self.is_builtin_workflow_id(&manifest.id)? || manifest.tags.iter().any(|t| t == "builtin" || t == "official")`。
4. **`stage_publish_assets`**（`service.rs`）：清理注释中遗留的 `（如 sp-*）` 措辞；保持对 `wf.shared.skills` / `wf.shared.mcp` 的自动依赖收集与打包，并确认工作流级 `shared.custom_hooks` 随 `workflow.zf.yaml` 完整保留发布。
5. **内置技能同步标签解析**（`crates/zf-workbench/src/state.rs`）：移除 `if id.starts_with("sp-") { vec!["builtin", "superpowers"] }`；新增辅助函数 `parse_skill_frontmatter_tags(content_md: &str) -> Vec<String>` 解析 `SKILL.md` YAML frontmatter 中的 `tags`（支持列表与逗号字符串），若未声明则默认 `["builtin", "protocol"]`，若已声明则保底补齐 `"builtin"` 并去重。

### 4.2 市场官方插件测试泛化（`crates/zf-market/src/lib.rs`）
- `official_plugins_validate_pack_and_install_persistently` 移除 `let id = "superpowers";`，改为遍历 `official-plugins/` 目录下所有包含 `zfw.toml` 的子目录（按目录名排序、断言至少 1 个），逐个执行校验、打包与持久化安装验证。

### 4.3 前端模型与 Mock 元数据化（`apps/desktop/src/`）
1. **`apps/desktop/src/components/studio/studioModel.ts`**：
   - `isBuiltinWorkflowEntry` 删除 `entry.id === "superpowers"`；
   - `isBuiltinWorkflowId` 删除 `clean === "superpowers"`，仅保留 `clean.includes(":")` 与 `marketEntries` 元数据判定。
2. **`apps/desktop/src/preview/mockBackend.ts`**：
   - 新增统一辅助函数 `isMockReadonlyWorkflow(id, state)`（查找 `state.marketEntries` 的 `tags` 含 `"builtin"`/`"official"`、`archive_rel_path.starts_with("builtins/")`，或匹配 `state.assetPlugins` 的 `plugin_id` / 命名空间前缀），替换全部 7 处 `id === "superpowers"` / `m.id === "superpowers"` 判定；
   - 保留 `superpowers` 作为 1 条带正规 `tags: ["official", "builtin", ...]` 元数据的官方插件演示条目（同步在其示例 YAML 中补充 `security_floor.forbidden_write_paths` 与 `session_reminders`，方便预览态验证只读渲染），并补充 1 条自定义可编辑工作流样例（如 `standard-delivery`，`tags: ["custom", "sdlc"]`，含基础 `shared` 配置），确保在浏览器预览模式可同时验证只读插件流与可编辑自定义流。

---

## 五、核心内置资产清理与 `official-plugins/superpowers` 迁回加固

### 5.1 核心内置资产、引擎注释与前端占位符清理
| 文件 | 改动内容 |
|---|---|
| `builtins/agents/worker.md`（L16） | 去除 `docs/superpowers/`、`.superpowers/` 点名，改为「严禁在业务仓库新建未声明的草稿目录或工作流私有状态目录；中间草稿一律写入 `$ZF_STAGE_DIR`，正式交付件统一通过 `zf artifact register` 登记」 |
| `builtins/skills/zf-core/SKILL.md`（L75, L145, L157） | 3 处特定路径替换同上，并补充说明：当工作流配置 `security_floor.forbidden_write_paths` 时，内核 `PreToolUse` Hook 将自动拦截写入 |
| `builtins/skills/zf-orchestrator/references/loop-and-recovery.md`（L9） | 标题改为 `## 2. 分轮次返工升级（有界修复循环）` |
| `crates/zf-engine/src/rsi.rs`（L7） | 注释改为通用描述「7 维度确定性轨迹分析，强制 `span:`/`event:`/`thread:`/`node:` 证据引用」 |
| `crates/zf-orchestrator/src/orchestrator.rs`（L2791, L8306） | 两处注释去除 `Superpowers` 引用，改为通用术语「有界修复循环升级策略」与「L1 渐进披露」 |
| `apps/desktop/src/views/FlowDetailView.tsx`（L2776） | `placeholder="superpowers-playbook"` → `placeholder="my-delivery-playbook"` |
| `apps/desktop/src/views/WorkflowStudioView.tsx`（L2289） | `placeholder="例如：Superpowers 工程研发交付流 (自定义)"` → `placeholder="例如：标准工程研发交付流 (自定义)"` |

### 5.2 `official-plugins/superpowers` 迁回声明式治理与 `brainstorm` 门禁加固
1. **`official-plugins/superpowers/workflow.zf.yaml`**：
   - `security_floor` 新增：
     ```yaml
     forbidden_write_paths:
       - docs/superpowers
       - .superpowers
     ```
   - 顶层新增 `session_reminders`：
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
           当前已由流程显式路由至 `brainstorm` 节点，即视为人类明确要求开展头脑风暴。严禁触发原版技能中的「信息看似完整或用户未主动要求可直接出设计」捷径！在起草 `design-spec` 并调用 `zf_review_request` 之前，必须先通过 `zf_ask` 与用户完成至少一轮意图澄清及多方案选型确认（除非用户在原始需求中显式声明「跳过头脑风暴直接出设计」）。
     ```
2. **`official-plugins/superpowers/agents/architect-designer.md` 与 `official-plugins/superpowers/skills/brainstorming/SKILL.md`**：
   - 在 `architect-designer.md` 核心纪律中明确 ZeroFlow `brainstorm` 节点的强制先问门禁（先读 `intake.triage-brief` 与现状代码 → 至少一轮 `zf_ask` 澄清关键决策并呈现 2–3 套备选方案权衡 → 获得用户确认后再落盘 `design-spec.md` 发起 `zf_review_request`）。
   - 在 `official-plugins/superpowers/skills/brainstorming/SKILL.md` 顶部显式补充「ZeroFlow 节点模式覆盖条款」，说明当运行在 ZeroFlow `brainstorm` 节点内时，禁止沿用下文面向通用聊天窗口的“未主动要求头脑风暴可直接出设计”捷径。

---

## 六、编排工坊工作流级配置支持（Model + UI）

### 6.1 `studioModel.ts` 强类型与无损往返
1. 新增/升级类型定义：
   - `StudioSharedConfig`：`runtime?`、`model?`、`reasoning_effort?`、`skills?: string[]`、`mcp?: string[]`、`hooks?: string[]`、`custom_hooks?: AgentHookConfig[]`、`env?: Record<string, string>`；
   - `StudioSessionReminder`：`title?: string`、`content: string`、`when?: "always" | "recovery_only"`、`roles?: string[]`、`nodes?: string[]`；
   - `StudioSecurityFloor` 补充 `protect_secrets?: boolean`、`forbidden_write_paths?: string[]`；
   - `StudioNodeData` 补充 `custom_hooks?: AgentHookConfig[]`；
   - `StudioWorkflowDoc` 升级 `shared?: StudioSharedConfig`，新增 `session_reminders?: StudioSessionReminder[]`。
2. **`sanitizeWorkflowDoc` 无损规范化**：
   - 保留并规范化 `shared`（去重清理 `skills`、`mcp`、`hooks`，保留有效 `custom_hooks`、`runtime`、`model`、`reasoning_effort`、`env`，继续剥离废弃 `cli`）；
   - 保留并规范化 `session_reminders`（去除空白条目，保留 `title`、`when`、`roles`、`nodes`、`content`）；
   - 修正 `security_floor` 裁剪逻辑：保留 `protect_secrets` 与去重清理后的 `forbidden_write_paths`，仅当全部字段均等于默认值（含 `protect_secrets !== false` 且 `forbidden_write_paths` 为空）时才省略该对象。
3. **`lintWorkflowDoc` 静态诊断**：
   - 校验 `security_floor.forbidden_write_paths` 每项为安全相对路径且非 `"."`；
   - 校验 `session_reminders` 正文非空；
   - 校验 `shared.custom_hooks` 启用项的 `command` 非空。

### 6.2 `WorkflowInspectorPanel.tsx` 与 `WorkflowStudioView.tsx` 桌面端 UI
严格遵循 `AGENTS.md`（三层 Design Tokens、零硬编码色值、纯 `lucide-react` 图标、无 Emoji、字号 ≥ `11px`、复用公共组件库、React Hooks 置于提前 `return` 之前）：
1. **`WorkflowStudioView.tsx`**：将已传入的 `sharedSkills` 与 `sharedMcps` 透传给 `<WorkflowInspectorPanel />`。
2. **`WorkflowInspectorPanel.tsx` 新增分区**：
   - **「工作流共享配置」折叠区**（徽标显示已选 Skills + MCP + 自定义 Hooks 总数）：
     - **共享 Skills**：复用 `<AssetPickerList />`（过滤 Core 强制技能 `zf-core` / `zf-orchestrator` / `zf-workflow-studio`），双向绑定 `doc.shared.skills`；
     - **共享 MCP 服务**：复用 `<AssetPickerList />`（过滤内置 `zeroflow-ui` / `zeroflow-core`），双向绑定 `doc.shared.mcp`；
     - **工作流自定义 Hooks**：展示一句只读说明“内核安全与恢复 Hook 由运行时自动启用”，下方复用与 `AgentsView.tsx` 一致的紧凑行编辑模式，支持添加/删除/启停切换、选择 5 类事件（`PreToolUse` / `PostToolUse` / `SessionStart` / `PreCompact` / `Stop`）、编辑 `matcher`、`command` 与可选 `timeout_ms`（ms），双向绑定 `doc.shared.custom_hooks`（YAML 中若有手写 `shared.hooks` 亦无损保留）；所有纯图标按钮配套 `title` 与 `aria-label`。
   - **「会话恢复提醒」折叠区**（徽标显示提醒条数）：
     - 复用 `.zf-compact-list` / `.zf-compact-item` 折叠列表样式，支持添加/删除/展开编辑每条提醒的标题、触发时机（`始终生效` / `仅压缩或恢复时`）、适用角色（`全部角色` / `仅执行节点` / `仅编排器`）、适用节点（逗号分隔，空表示全节点）与提醒正文。
   - **「安全策略」分区扩展**：
     - 新增 `protect_secrets` 开关（默认开启，保护 `.env` / 私钥等凭证）；
     - 新增「禁止写入路径」多行 `<Textarea />`（每行一个相对路径前缀，使用本地草稿态同步避免换行跳标）。
   - **只读态**：插件工作流下所有新增控件以 `disabled={readOnly}` 完整呈现真实配置（例如打开 `superpowers` 可直接只读查看其声明的 `forbidden_write_paths` 与 `session_reminders`）。

---

## 七、测试与验收计划

1. **`zf-contracts` 单元测试**：
   - `SharedConfig.custom_hooks`、`NodeSpec.custom_hooks`、`SessionReminderSpec`、`SecurityFloor.forbidden_write_paths` 的 YAML 解析、序列化与非法值校验；
   - `resolve_merged_execution_config` 对 `shared.skills` / `shared.mcp` / `shared.hooks` / `shared.custom_hooks` 合并及同 `id` 覆盖顺序；
   - `hook_rules::evaluate_pre_tool` 对 `forbidden_write_paths` 的文件写拦截、路径段边界防误杀（`docs/superpowers-guide.md` 放行）、只读命令放行、`$ZF_STAGE_DIR` 放行、Shell 写命令（`>`/`mkdir`/`mv`/`cd ... && touch`）拦截。
2. **`zf-engine` 集成测试**：
   - `HookSessionStart` 验证通用非 `superpowers` 工作流声明 `session_reminders` 在 `startup` vs `compact`、`orchestrator` vs `executor`、`nodes` 命中与未命中时的精准过滤；
   - `HookPreToolUse` 验证工作流声明 `forbidden_write_paths` 时拒绝写入并产出 `dev_trace_span`；
   - 既有 `v6_superpowers_rsi_e2e.rs` 在核心移除硬编码后通过 `official-plugins/superpowers/workflow.zf.yaml` 的声明式 `session_reminders` 继续完整通过。
3. **`zf-market` & `zf-workbench` 测试**：
   - `official_plugins_validate_pack_and_install_persistently` 动态遍历 `official-plugins/*` 全通过；
   - `zf-workbench` 验证任意官方插件/自定义插件仅凭元数据即可正确判定只读与可写；`state.rs` 验证内置技能 `SKILL.md` frontmatter `tags` 解析；验证包含 `shared.skills` / `shared.mcp` / `shared.custom_hooks` 的自定义工作流经 `svc_market_publish_from_yaml` 发布后再读取完整无损。
4. **全仓校验与桌面端实景核查**：
   - `cargo test --workspace` 全绿；
   - `cargo check -p zf-workbench -p zeroflow-desktop` 0 errors / 0 warnings；
   - `cd apps/desktop && npx tsc --noEmit && npm run build` 0 errors；
   - 浏览器实景（`http://localhost:1420`）核查亮/暗双模式下编排工坊的只读插件流与可编辑自定义流的工作流级 Skills / MCP / Hooks / 恢复提醒 / 禁写路径编辑及 YAML 双向同步，控制台 0 报错。

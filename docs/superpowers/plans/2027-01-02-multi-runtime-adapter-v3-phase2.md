# ZeroFlow 多运行时适配 v3（二期）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 `ZeroFlow v0.6.0`（一期 `runtime@3.0.0`）基础上完成二期全部交付：将 WIT 契约增量升级至 `zeroflow:runtime@3.1.0`，落地 10 级有序思考谱系与按规范 `modelId` 持久化记忆、同族模型变体折叠与 Speed/Fast 等泛化选项全栈闭环、全量 9 插件 `/` 命令与 MCP Prompts 发现（含作用域隔离、同名让权与双端禁 Steer `/`）、诚实三态认证与 `context_window` 探测，并同步清零一期 3 项遗留小技术债。

**Architecture:** 契约层推进至 `zeroflow:runtime@3.1.0` 一次性补齐强类型边界（`AuthStatus` 三态、`OptionPatch.clear_reasoning_effort`、`TurnRequest.extra_options_override`、`SlashCommandDescriptor.{aliases, insert_only}`），将 10 级思考谱系、最近档向下偏向吸附、模型族变体折叠与斜杠作用域策略统一收口在 `zf-contracts` 纯模块，将二进制指纹探测缓存、本地 Markdown 命令扫描与被动 ACP 静止态探测沉入 `zf-runtime-kit`，9 个插件如实上报原始元数据并同步升级，经 `zf-orchestrator` / `zf-workbench` / `zf-remote` / Tauri IPC 打通至沉静克制的桌面端组件（拆分 `ModelOptionPopover.tsx` 控体积）。

**Tech Stack:** Rust Workspace（`zf-contracts`, `zf-store`, `zf-host`, `zf-runtime-kit`, `zf-orchestrator`, `zf-workbench`, `zf-remote`, `zf-cli`, `zeroflow-desktop` + 9 `plugins/zf-runtime-*`）、ZeroPluginFW v2（WIT `zeroflow:runtime@3.1.0`）、SQLite（幂等增量迁移）、Tauri v2、React 19 + TypeScript + Vite + Bun Test。

## Global Constraints

- 全中文规范：文档、新增/修改代码注释与面向用户提示统一使用中文；思考等级档位展示名延续 `v0.5.3` 统一英文（`Default / Off / Minimal / Low / Medium / High / XHigh / Max / Ultra`）。
- 严格零副作用被动探测：静止态探测维持 6s 超时预算 + `kill_process_tree` 兜底 + 禁用用户 Hooks 与外部 MCP 冷启（`mcpServers: []`）；MCP Prompts 仅由活跃会话经 `CommandsUpdated` 实时上报并按 `(workspace_id, runtime_id)` 缓存。
- 跨平台与 Windows 子进程红线：非测试同步子进程统一用 `zf_vault::proc::hidden_command`，异步子进程统一调用 `zf_runtime_kit::proc::configure_isolated_command`（`CREATE_NO_WINDOW`）。
- SQLite 向前兼容迁移红线：`schema.rs` 建表与 `store.rs` 幂等 `ALTER TABLE` / `CREATE TABLE IF NOT EXISTS` 必须同步补齐，绝不破坏存量用户库。
- 6 面一致性铁律：`zf-workbench` ↔ `src-tauri/src/commands.rs` ↔ 远端 SSH/WSL RPC（`zf-remote` & `src-tauri/src/remote/`）↔ 前端 `api.ts`/`types.ts`/`hostApi.ts` ↔ 浏览器高仿真预览 `mockBackend.ts`/`mockRuntimeV3Fixtures.ts` ↔ 双语字典 `zh-Hans.ts`/`en.ts`。
- 静态工程护栏与单文件棘轮：新增文件与改动必须 100% 通过 `node scripts/guardrails.mjs`（禁硬编码 `#hex`、禁 `transition: all`、禁 `<11px`、禁原生 `<select>`、禁感叹号/装饰 Emoji、禁个人绝对路径、单文件 ≤ 2,500 行或严格低于既有棘轮基线）。
- 绝不自动执行 `git push`，绝不直接读写生产 `$ZF_HOME`；测试严禁固定 `sleep` 轮询或依赖外网。

---

## File Structure Map

| 模块 | 新增文件 | 修改文件 |
| --- | --- | --- |
| 契约与纯领域引擎 | `crates/zf-contracts/src/reasoning.rs`<br>`crates/zf-contracts/src/model_catalog.rs`<br>`crates/zf-contracts/src/slash_policy.rs` | `contracts/zeroflow.wit`<br>`crates/zf-contracts/src/lib.rs` |
| SQLite 持久化 | — | `crates/zf-store/src/schema.rs`<br>`crates/zf-store/src/store.rs`<br>`crates/zf-store/src/runtime_v3_store.rs` |
| 宿主契约与校验 | — | `crates/zf-host/src/zpf_host.rs`<br>`crates/zf-host/src/runtime_v3_validation.rs` |
| 共享运行时工具箱 | `crates/zf-runtime-kit/src/probe_cache.rs`<br>`crates/zf-runtime-kit/src/command_scan.rs` | `crates/zf-runtime-kit/src/{lib,acp,acp_modes,acp_subagent,acp_v3,acp_v3_tests,contract_test}.rs` |
| 9 个运行时插件 | `plugins/zf-runtime-claude/src/session_v3/{mod,core,protocol}.rs`（拆分原单文件） | 全部 9 个 `plugins/zf-runtime-*/zpf.toml` 与 `src/*.rs`（含 Pi 异步 `materialize.rs`） |
| 编排与工作台后端 | `crates/zf-orchestrator/src/physical_lock.rs` | `crates/zf-orchestrator/src/{lib,orchestrator,session_binding,session_pool,orchestrator_runtime_v3,ipc_handler,runtime_v3_bridge}.rs`<br>`crates/zf-workbench/src/{protocol,service,protocol_runtime_v3,service_runtime_v3,copilot}.rs`<br>`crates/zf-bot/src/executor.rs`<br>`crates/zf-remote/src/*.rs`<br>`apps/desktop/src-tauri/src/{commands,lib,remote/*}.rs` |
| 桌面端前端与预览 | `apps/desktop/src/utils/modelCatalogFold.ts`<br>`apps/desktop/src/components/chat/ModelOptionPopover.tsx`<br>`apps/desktop/tests/modelCatalogFold.test.ts`<br>`apps/desktop/tests/composerSlashSearch.test.ts` | `apps/desktop/src/{runtimeV3Types,types,api,hostApi,App}.ts`<br>`apps/desktop/src/components/chat/{flowSessionStore,composerSlashSearch,ChatComposer}.ts(x)`<br>`apps/desktop/src/views/{PlainChatView,FlowDetailView,RuntimesView}.tsx`<br>`apps/desktop/src/preview/{localPreviewRpc,mockBackend,mockRuntimeV3Fixtures}.ts`<br>`apps/desktop/src/i18n/messages/{zh-Hans,en}.ts`<br>`apps/desktop/src/styles/runtime-v3.css` |

---

### Task 1: 领域纯引擎——10 级思考谱系、模型族变体折叠与斜杠命令作用域策略（`zf-contracts`）

**Files:**
- Create: `crates/zf-contracts/src/reasoning.rs`
- Create: `crates/zf-contracts/src/model_catalog.rs`
- Create: `crates/zf-contracts/src/slash_policy.rs`
- Modify: `crates/zf-contracts/src/lib.rs:1-20`
- Test: 三个模块内联 `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `crate::zeroflow_runtime::types::{ModelDescriptor, OptionChoice, OptionDescriptor, OptionKind, OptionRole, OptionValue}`
- Produces:
  - `zf_contracts::reasoning::{effort_rank, canonical_effort_label, sort_efforts_by_rank, snap_reasoning_effort, canonical_model_memory_key}`
  - `zf_contracts::model_catalog::{SYNTHETIC_OPTION_PREFIX, SYNTHETIC_CONTEXT_OPTION_ID, SYNTHETIC_SPEED_OPTION_ID, FoldedModelGroup, ModelVariantTarget, fold_runtime_models, resolve_folded_model_selection, strip_synthetic_extra_options}`
  - `zf_contracts::slash_policy::{SlashFlowScope, SlashCommandPriority, SlashScopeVerdict, is_slash_command_input, extract_slash_command_name, evaluate_plain_chat_slash_scope, is_builtin_for_scope, command_priority_rank}`

- [ ] **Step 1: 在 `crates/zf-contracts/src/lib.rs` 注册新模块并创建三个模块的测试骨架（TDD RED）**

修改 `crates/zf-contracts/src/lib.rs` 增加模块声明：

```rust
pub mod model_catalog;
pub mod reasoning;
pub mod slash_policy;
```

创建 `crates/zf-contracts/src/reasoning.rs`（仅放未实现桩与完整单测）：

```rust
//! 10 级有序思考等级谱系、跨模型最近档向下偏向吸附与规范 `modelId` 记忆键归一。

/// 返回思考等级的规范有序秩（0..=9）；`"default"` / `"auto"` 与未知字符串返回 `None`。
pub fn effort_rank(_raw: &str) -> Option<u8> {
    todo!("implement effort_rank")
}

/// 返回统一英文展示标签（与 `v0.5.3` 术语规范一致）。
pub fn canonical_effort_label(_raw: &str) -> String {
    todo!("implement canonical_effort_label")
}

/// 按 10 级谱系升序排列模型支持的思考档位，保留原厂字符串与未知项相对顺序。
pub fn sort_efforts_by_rank(_efforts: &[String]) -> Vec<String> {
    todo!("implement sort_efforts_by_rank")
}

/// 跨模型/跨运行时吸附思考等级：精确/同秩别名优先，否则按秩差最小吸附且平局偏向更低秩。
pub fn snap_reasoning_effort(
    _desired: Option<&str>,
    _supported: &[String],
    _default_effort: Option<&str>,
) -> Option<String> {
    todo!("implement snap_reasoning_effort")
}

/// 计算用于持久化偏好记忆的规范 `modelId` 键；浮动别名（`default`/`auto`/`latest`）返回 `None`。
pub fn canonical_model_memory_key(_raw_model_id: &str) -> Option<String> {
    todo!("implement canonical_model_memory_key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_rank_covers_ten_ordered_tiers_and_aliases() {
        assert_eq!(effort_rank("off"), Some(0));
        assert_eq!(effort_rank("none"), Some(0));
        assert_eq!(effort_rank("minimal"), Some(1));
        assert_eq!(effort_rank("low"), Some(2));
        assert_eq!(effort_rank("low-medium"), Some(3));
        assert_eq!(effort_rank("medium"), Some(4));
        assert_eq!(effort_rank("med"), Some(4));
        assert_eq!(effort_rank("medium_high"), Some(5));
        assert_eq!(effort_rank("high"), Some(6));
        assert_eq!(effort_rank("xhigh"), Some(7));
        assert_eq!(effort_rank("extra-high"), Some(7));
        assert_eq!(effort_rank("max"), Some(8));
        assert_eq!(effort_rank("ultra"), Some(9));
        assert_eq!(effort_rank("ultrathink"), Some(9));
        assert_eq!(effort_rank("default"), None);
        assert_eq!(effort_rank("auto"), None);
    }

    #[test]
    fn snap_reasoning_effort_prefers_exact_then_downward_tie_break() {
        let supported = vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "max".into(),
        ];
        // xhigh(7) 距 high(6) 与 max(8) 等距，平局向下吸附至 high
        assert_eq!(
            snap_reasoning_effort(Some("xhigh"), &supported, Some("medium")),
            Some("high".into())
        );
        // 别名 extra_high(7) 同样向下吸附至 high
        assert_eq!(
            snap_reasoning_effort(Some("extra_high"), &supported, Some("medium")),
            Some("high".into())
        );
        // 精确/大小写匹配原样保留目标运行时原串
        let mixed = vec!["Low".into(), "High".into()];
        assert_eq!(
            snap_reasoning_effort(Some("high"), &mixed, None),
            Some("High".into())
        );
        // 目标无思考档位时必须清空
        assert_eq!(snap_reasoning_effort(Some("high"), &[], None), None);
        // default/None 保持 None
        assert_eq!(snap_reasoning_effort(Some("default"), &supported, Some("medium")), None);
        // 未知字符串回退默认档
        assert_eq!(
            snap_reasoning_effort(Some("custom-weird"), &supported, Some("medium")),
            Some("medium".into())
        );
    }

    #[test]
    fn canonical_model_memory_key_strips_variants_and_rejects_floating_aliases() {
        assert_eq!(canonical_model_memory_key(""), None);
        assert_eq!(canonical_model_memory_key("default"), None);
        assert_eq!(canonical_model_memory_key("Auto"), None);
        assert_eq!(canonical_model_memory_key("latest"), None);
        assert_eq!(
            canonical_model_memory_key("claude-sonnet-4-6[1m]"),
            Some("claude-sonnet-4-6".into())
        );
        assert_eq!(
            canonical_model_memory_key("gemini-3-pro-thinking-high-fast"),
            Some("gemini-3-pro".into())
        );
        assert_eq!(
            canonical_model_memory_key("openai/gpt-5.4:xhigh"),
            Some("openai/gpt-5.4".into())
        );
    }
}
```

创建 `crates/zf-contracts/src/model_catalog.rs`（含单测骨架，覆盖 `[1m]` 折叠、`-thinking-*` 折叠、`-fast` 折叠、单条孤立不折叠、日期快照归组、双向还原与 `__zf_*` 剥离）：

```rust
//! 确定性模型族变体折叠引擎（单源规则，供后端选项解析与前端展示对齐）。

use serde::{Deserialize, Serialize};
use crate::zeroflow_runtime::types::{
    ModelDescriptor, OptionChoice, OptionDescriptor, OptionKind, OptionRole, OptionValue,
};

pub const SYNTHETIC_OPTION_PREFIX: &str = "__zf_";
pub const SYNTHETIC_CONTEXT_OPTION_ID: &str = "__zf_context_tier";
pub const SYNTHETIC_SPEED_OPTION_ID: &str = "__zf_speed";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelVariantTarget {
    pub model_id: String,
    pub context_tier: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub context_window: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldedModelGroup {
    pub base_id: String,
    pub display_name: String,
    pub primary_model_id: String,
    pub is_default: bool,
    pub context_window: u32,
    pub description: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<String>,
    pub options: Vec<OptionDescriptor>,
    pub variants: Vec<ModelVariantTarget>,
    pub snapshots: Vec<ModelDescriptor>,
}

pub fn fold_runtime_models(_models: &[ModelDescriptor]) -> Vec<FoldedModelGroup> {
    todo!("implement fold_runtime_models")
}

/// 根据折叠主模型 + 选择的思考等级与选项，还原真实下发给运行时的 `model_id` 与有效思考等级。
pub fn resolve_folded_model_selection(
    _group: &FoldedModelGroup,
    _selected_effort: Option<&str>,
    _selected_options: &[OptionValue],
) -> (String, Option<String>) {
    todo!("implement resolve_folded_model_selection")
}

/// 剥离仅用于折叠 UI 的 `__zf_*` 合成选项，严禁透传给底层运行时插件。
pub fn strip_synthetic_extra_options(_options: &[OptionValue]) -> Vec<OptionValue> {
    todo!("implement strip_synthetic_extra_options")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_model(id: &str, name: &str, ctx: u32, efforts: &[&str]) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            display_name: name.into(),
            context_window: ctx,
            description: None,
            is_default: false,
            default_reasoning_effort: efforts.first().map(|s| s.to_string()),
            supported_reasoning_efforts: efforts.iter().map(|s| s.to_string()).collect(),
            options: Vec::new(),
        }
    }

    #[test]
    fn folds_1m_context_and_fast_and_thinking_variants_and_resolves_real_id() {
        let models = vec![
            mk_model("claude-sonnet-4-6", "Claude Sonnet 4.6", 200_000, &["low", "medium", "high"]),
            mk_model("claude-sonnet-4-6[1m]", "Claude Sonnet 4.6 [1m]", 1_000_000, &["low", "medium", "high"]),
            mk_model("claude-sonnet-4-6-20250514", "Claude Sonnet 4.6 (20250514)", 200_000, &["medium"]),
            mk_model("agy-pro-thinking-low", "Agy Pro Low", 128_000, &[]),
            mk_model("agy-pro-thinking-high", "Agy Pro High", 128_000, &[]),
            mk_model("agy-pro-thinking-high-fast", "Agy Pro High Fast", 128_000, &[]),
            mk_model("solo-model[1m]", "Solo 1M", 1_000_000, &[]),
        ];
        let groups = fold_runtime_models(&models);
        assert_eq!(groups.len(), 3);

        let sonnet = groups.iter().find(|g| g.base_id == "claude-sonnet-4-6").unwrap();
        assert_eq!(sonnet.snapshots.len(), 1);
        assert_eq!(sonnet.snapshots[0].id, "claude-sonnet-4-6-20250514");
        assert!(sonnet.options.iter().any(|o| o.id == SYNTHETIC_CONTEXT_OPTION_ID));
        let (resolved_1m, _) = resolve_folded_model_selection(
            sonnet,
            Some("high"),
            &[OptionValue { id: SYNTHETIC_CONTEXT_OPTION_ID.into(), value: "1m".into() }],
        );
        assert_eq!(resolved_1m, "claude-sonnet-4-6[1m]");

        let agy = groups.iter().find(|g| g.base_id == "agy-pro").unwrap();
        assert_eq!(agy.supported_reasoning_efforts, vec!["low", "high"]);
        assert!(agy.options.iter().any(|o| o.id == SYNTHETIC_SPEED_OPTION_ID));
        let (resolved_fast, effort_out) = resolve_folded_model_selection(
            agy,
            Some("high"),
            &[OptionValue { id: SYNTHETIC_SPEED_OPTION_ID.into(), value: "true".into() }],
        );
        assert_eq!(resolved_fast, "agy-pro-thinking-high-fast");
        assert_eq!(effort_out, None);

        // 孤立单条 [1m] 严禁折叠改名
        let solo = groups.iter().find(|g| g.primary_model_id == "solo-model[1m]").unwrap();
        assert_eq!(solo.display_name, "Solo 1M");
        assert!(solo.options.is_empty());
    }

    #[test]
    fn strips_synthetic_options_only() {
        let out = strip_synthetic_extra_options(&[
            OptionValue { id: SYNTHETIC_CONTEXT_OPTION_ID.into(), value: "1m".into() },
            OptionValue { id: "fast_mode".into(), value: "true".into() },
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "fast_mode");
    }
}
```

创建 `crates/zf-contracts/src/slash_policy.rs`（含单测骨架）：

```rust
//! `/` 命令作用域隔离（PlainChat vs Workflow）、Steer 拦截判定与 4 级同名优先级裁决。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlashFlowScope {
    PlainChat,
    Workflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SlashCommandPriority {
    Builtin = 0,
    Provider = 1,
    SkillOrMcpPrompt = 2,
    Plugin = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashScopeVerdict {
    Allow,
    RejectWorkflowOnly { command: String },
}

pub fn is_slash_command_input(_text: &str) -> bool {
    todo!("implement is_slash_command_input")
}

pub fn extract_slash_command_name(_text: &str) -> Option<String> {
    todo!("implement extract_slash_command_name")
}

pub fn is_builtin_for_scope(_command: &str, _scope: SlashFlowScope) -> bool {
    todo!("implement is_builtin_for_scope")
}

/// 判定普通对话下输入的命令是否被工作流作用域拦截：
/// `/dispatch`、`/recover`、`/rework` 一律拒绝；`/status`、`/diff` 仅当当前运行时真实声明同名原生命令时放行。
pub fn evaluate_plain_chat_slash_scope(
    _text: &str,
    _runtime_native_commands: &[String],
) -> SlashScopeVerdict {
    todo!("implement evaluate_plain_chat_slash_scope")
}

pub fn command_priority_rank(_category: &str) -> SlashCommandPriority {
    todo!("implement command_priority_rank")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_chat_blocks_workflow_commands_unless_runtime_natively_declares_status_or_diff() {
        assert_eq!(
            evaluate_plain_chat_slash_scope("/dispatch", &[]),
            SlashScopeVerdict::RejectWorkflowOnly { command: "/dispatch".into() }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/rework node1 fix", &["rework".into()]),
            SlashScopeVerdict::RejectWorkflowOnly { command: "/rework".into() }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/status", &[]),
            SlashScopeVerdict::RejectWorkflowOnly { command: "/status".into() }
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/status", &["status".into()]),
            SlashScopeVerdict::Allow
        );
        assert_eq!(
            evaluate_plain_chat_slash_scope("/diff", &["/diff".into()]),
            SlashScopeVerdict::Allow
        );
        assert_eq!(evaluate_plain_chat_slash_scope("/clear", &[]), SlashScopeVerdict::Allow);
        assert_eq!(evaluate_plain_chat_slash_scope("普通消息", &[]), SlashScopeVerdict::Allow);
    }

    #[test]
    fn builtin_scope_and_priority_order_are_strict() {
        assert!(is_builtin_for_scope("/clear", SlashFlowScope::PlainChat));
        assert!(is_builtin_for_scope("model", SlashFlowScope::PlainChat));
        assert!(!is_builtin_for_scope("/dispatch", SlashFlowScope::PlainChat));
        assert!(is_builtin_for_scope("/dispatch", SlashFlowScope::Workflow));
        assert!(command_priority_rank("builtin") < command_priority_rank("provider"));
        assert!(command_priority_rank("provider") < command_priority_rank("mcp_prompt"));
        assert!(command_priority_rank("mcp_prompt") == command_priority_rank("skill"));
        assert!(command_priority_rank("skill") < command_priority_rank("plugin"));
    }

    #[test]
    fn detects_slash_commands_for_steer_guard() {
        assert!(is_slash_command_input("/compact focus on bugs"));
        assert!(is_slash_command_input("   /review"));
        assert!(!is_slash_command_input("/ path with space"));
        assert!(!is_slash_command_input("请帮我看看 /api/v1"));
    }
}
```

- [ ] **Step 2: 运行单测确认全部 RED 失败**

Run: `cargo test -p zf-contracts reasoning model_catalog slash_policy --quiet`
Expected: FAIL（`not yet implemented` panic）

- [ ] **Step 3: 完整实现 `reasoning.rs`、`model_catalog.rs` 与 `slash_policy.rs`**

在 `crates/zf-contracts/src/reasoning.rs` 中实现：
- `normalize_effort_token`（去空白、小写、`_` 与空白折成 `-`）；
- `effort_rank` 完整匹配 0..=9 全部别名表；
- `canonical_effort_label` 返回标准英文标签（`Off`/`Minimal`/`Low`/`Low-Medium`/`Medium`/`Medium-High`/`High`/`XHigh`/`Max`/`Ultra`，未知保留原串）；
- `sort_efforts_by_rank` 稳定排序（有秩按 `(0, rank, idx)`，无秩按 `(1, 0, idx)`，去重保首次原串）；
- `snap_reasoning_effort` 先精确大小写不敏感匹配，再同秩匹配，再按 `(abs_diff, rank)` 最小（自然实现平局向下偏向！），未知秩回退 `default_effort`；
- `canonical_model_memory_key` 循环剥离尾部 `-fast`/`:fast`、`[1m]`/`[200k]`/`-1m`/`:1m`、`-thinking-<lvl>`/`-<lvl>-thinking`/`:<lvl>`，拒绝空串与 `default`/`auto`/`latest`/`none`。

在 `crates/zf-contracts/src/model_catalog.rs` 中实现：
- 解析函数 `parse_model_variant_axes(id: &str)` 提取 `(base_id, context_tier, effort, speed, snapshot_date)`；
- 按 `base_id` 聚合同运行时模型：
  - 将带 `snapshot_date` 且同 `base_id` 存在非日期主模型的条目放入 `snapshots`；
  - 若剩余变体 `len() == 1`，原样保留为未折叠 `FoldedModelGroup`（`primary_model_id = m.id`、`display_name = m.display_name`、零合成选项）；
  - 若 `len() >= 2`：合并 `supported_reasoning_efforts`（按 `sort_efforts_by_rank` 排序）、合并原生 `options`、存在多个上下文档时追加 `SYNTHETIC_CONTEXT_OPTION_ID`、存在多个速度档且无原生 `OptionRole::Speed` 时追加 `SYNTHETIC_SPEED_OPTION_ID`；
- `resolve_folded_model_selection` 按 `(context_tier, effort, speed)` 精确匹配 `group.variants`，若变体自身承载了 `effort` 则返回的下发 `effort` 为 `None`（避免同时传 `-thinking-high` 模型 ID 又传重复 `--effort`），否则保留 `selected_effort`；
- `strip_synthetic_extra_options` 过滤 `!o.id.starts_with(SYNTHETIC_OPTION_PREFIX)`。

在 `crates/zf-contracts/src/slash_policy.rs` 中实现：
- `extract_slash_command_name` 匹配首 token 以 `/` 开头且 `/` 后首字符为 ASCII 字母或数字（排除裸 `/` 或文件路径 `/usr/bin`？注意：`extract_slash_command_name("/foo/bar")` 不算命令，仅允许 `[A-Za-z0-9_:-]` 字符构成的命令名！）；
- `is_slash_command_input` 等价 `extract_slash_command_name(text).is_some()`；
- `evaluate_plain_chat_slash_scope` 严格拦截 `dispatch`/`recover`/`rework`，对 `status`/`diff` 检查 `runtime_native_commands` 是否声明同名命令；
- `is_builtin_for_scope` 与 `command_priority_rank` 实现 4 级优先级。

- [ ] **Step 4: 运行单测确认全部 PASS**

Run: `cargo test -p zf-contracts --quiet`
Expected: PASS，全部测试通过（0 failures）。

- [ ] **Step 5: 提交 Task 1**

```bash
git add crates/zf-contracts/src/lib.rs crates/zf-contracts/src/reasoning.rs crates/zf-contracts/src/model_catalog.rs crates/zf-contracts/src/slash_policy.rs
git commit -m "feat(contracts): 新增 10 级思考谱系、模型族变体折叠与斜杠作用域策略"
```

---

### Task 2: SQLite 持久化与幂等增量迁移——`model_option_preferences` 与 `flows.extra_options_json`（`zf-store`）

**Files:**
- Modify: `crates/zf-store/src/schema.rs:118-145, 810-850`
- Modify: `crates/zf-store/src/store.rs:5115-5165`（增量迁移入口与 `row_to_flow` 读取 `extra_options_json`）
- Modify: `crates/zf-store/src/runtime_v3_store.rs:1-80, 367-410`
- Modify: `crates/zf-store/src/lib.rs`（导出 `ModelOptionPreferenceRecord`）
- Test: `crates/zf-store/src/runtime_v3_store.rs` `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: `zf_contracts::reasoning::canonical_model_memory_key`
- Produces:
  - `zf_store::ModelOptionPreferenceRecord { runtime_id, canonical_model_id, reasoning_effort, extra_options: BTreeMap<String, String>, updated_at }`
  - `FlowRecord.extra_options: BTreeMap<String, String>`（带 `#[serde(default)]`）
  - `Store::get_model_option_preference(&self, runtime_id: &str, raw_model_id: &str) -> Result<Option<ModelOptionPreferenceRecord>, StoreError>`
  - `Store::list_model_option_preferences(&self, runtime_id: Option<&str>) -> Result<Vec<ModelOptionPreferenceRecord>, StoreError>`
  - `Store::upsert_model_option_preference(&self, runtime_id: &str, raw_model_id: &str, reasoning_effort: Option<&str>, extra_options: &BTreeMap<String, String>) -> Result<Option<ModelOptionPreferenceRecord>, StoreError>`
  - `Store::update_flow_runtime_options_full(&self, flow_id: &str, permission_mode: Option<&str>, interaction_mode: Option<&str>, reasoning_effort: Option<&str>, extra_options: Option<&BTreeMap<String, String>>) -> Result<(), StoreError>`

- [ ] **Step 1: 在 `crates/zf-store/src/runtime_v3_store.rs` 新增失败回归测试（TDD RED）**

追加 3 个测试函数：
1. `legacy_db_migrates_flows_extra_options_json_and_model_option_preferences_table`：先手工建不含 `extra_options_json` 与 `model_option_preferences` 的旧版 SQLite 数据库，再 `Store::open` 验证幂等迁移成功、老 flow 读出 `extra_options.is_empty()`、重复打开不报错；
2. `model_option_preferences_normalizes_key_and_ignores_floating_aliases`：对 `claude-sonnet-4-6[1m]` 写入偏好后，用 `claude-sonnet-4-6` 能读到同一条记录；对 `"default"` / `"auto"` 调用 `upsert_model_option_preference` 返回 `Ok(None)` 且不落库；
3. `update_flow_runtime_options_full_persists_extra_options_and_strips_synthetic_keys`：写入 `extra_options`（含 `__zf_context_tier` 与 `fast_mode`），确认落库自动剥离 `__zf_*` 仅保留真实 `fast_mode: "true"`，重启后读取一致。

- [ ] **Step 2: 运行测试确认编译/断言 RED**

Run: `cargo test -p zf-store legacy_db_migrates_flows_extra_options --quiet`
Expected: FAIL（类型/方法未定义）

- [ ] **Step 3: 实现 Schema、幂等迁移与 Store CRUD**

1. 在 `crates/zf-store/src/schema.rs`：
   - `flows` 建表追加 `extra_options_json TEXT NOT NULL DEFAULT '{}'`；
   - 新增 `CREATE TABLE IF NOT EXISTS model_option_preferences (runtime_id TEXT NOT NULL, canonical_model_id TEXT NOT NULL, reasoning_effort TEXT, extra_options_json TEXT NOT NULL DEFAULT '{}', updated_at TEXT NOT NULL, PRIMARY KEY (runtime_id, canonical_model_id));`。
2. 在 `crates/zf-store/src/store.rs`：
   - 在既有 `ALTER TABLE flows ADD COLUMN reasoning_effort TEXT;` 迁移位置下方幂等补齐 `ensure_column(&conn, "flows", "extra_options_json", "TEXT NOT NULL DEFAULT '{}'")?` 与 `CREATE TABLE IF NOT EXISTS model_option_preferences ...`；
   - 更新 `FlowRecord` 增加 `#[serde(default)] pub extra_options: BTreeMap<String, String>` 及所有 `SELECT ... FROM flows` 列的读取（损坏 JSON 按 `BTreeMap::new()` 安全回退，绝不崩溃）。
3. 在 `crates/zf-store/src/runtime_v3_store.rs`：
   - 实现 `ModelOptionPreferenceRecord`、`get_model_option_preference`、`list_model_option_preferences`、`upsert_model_option_preference`（内部先过滤掉 `zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX` 键与空值，并经 `canonical_model_memory_key` 规范化）；
   - 实现 `update_flow_runtime_options_full`（当 `extra_options` 为 `Some(map)` 时清洗 `__zf_*` 后序列化写入 `extra_options_json`，为 `None` 时保留原值）；保留原 `update_flow_runtime_options` 委托调用 `update_flow_runtime_options_full(..., None)` 零破坏既有调用方。

- [ ] **Step 4: 运行 `zf-store` 全量单测确认 PASS**

Run: `cargo test -p zf-store --quiet`
Expected: PASS，全部测试通过。

- [ ] **Step 5: 提交 Task 2**

```bash
git add crates/zf-store/src/schema.rs crates/zf-store/src/store.rs crates/zf-store/src/runtime_v3_store.rs crates/zf-store/src/lib.rs
git commit -m "feat(store): 新增 model_option_preferences 表与 flows.extra_options_json 幂等迁移"
```

---

### Task 3: 原子升级 `zeroflow:runtime@3.1.0` 契约与全仓强校验对齐（`contracts` + `zf-host` + 9 插件结构对齐）

**Files:**
- Modify: `contracts/zeroflow.wit:1-516`
- Modify: `crates/zf-host/src/zpf_host.rs:295-320`
- Modify: `crates/zf-host/src/runtime_v3_validation.rs:1-160`
- Modify: 全部 9 个 `plugins/zf-runtime-*/zpf.toml`（`"zeroflow.runtime" = "^3.1"` 与 `interface = "zeroflow.runtime/adapter@3.1.0"`）
- Modify: 全部受新字段影响的结构体字面量（9 个插件 `src/*.rs`、`crates/zf-runtime-kit`、`crates/zf-orchestrator`、`crates/zf-workbench`、`crates/zf-bot`、`crates/zf-cli` 及测试桩 `stub_runtime.rs` / `cross_runtime_resume_e2e.rs` / `orchestrator_runtime_v3_tests.rs`）
- Test: `crates/zf-host/src/runtime_v3_validation.rs` 单元测试

**Interfaces:**
- Consumes: Task 1（`zf-contracts`）
- Produces:
  - WIT `zeroflow:runtime@3.1.0` 生成绑定：`AuthState::{Authenticated, Unauthenticated, Unknown}`、`AuthStatus { state, account_label, auth_method, login_hint }`、`RuntimeInfo.auth: AuthStatus`、`OptionPatch.clear_reasoning_effort: bool`、`TurnRequest.extra_options_override: Vec<OptionValue>`、`SlashCommandDescriptor.{aliases: Vec<String>, insert_only: bool}`
  - 扩充后的 `zf_host::runtime_v3_validation::validate_runtime_info`

- [ ] **Step 1: 在 `contracts/zeroflow.wit` 升级 `zeroflow:runtime@3.1.0` 并在 `runtime_v3_validation.rs` 写失败单测（TDD RED）**

编辑 `contracts/zeroflow.wit`：
- 第 2 行：`package zeroflow:runtime@3.1.0;`
- 新增 `enum auth-state { authenticated, unauthenticated, unknown }` 与 `record auth-status { state: auth-state, account-label: option<string>, auth-method: option<string>, login-hint: option<string> }`
- `slash-command-descriptor` 追加 `aliases: list<string>`、`insert-only: bool`
- `runtime-info` 将 `authenticated: bool` + `account-label: option<string>` 替换为 `auth: auth-status`
- `turn-request` 追加 `extra-options-override: list<option-value>`
- `option-patch` 追加 `clear-reasoning-effort: bool`

在 `crates/zf-host/src/runtime_v3_validation.rs` 的测试模块新增以下失败用例：
1. `rejects_duplicate_model_ids_and_invalid_default_effort`
2. `accepts_case_insensitive_default_effort_match`
3. `rejects_duplicate_option_ids_empty_select_and_dangling_conflict_ref`
4. `rejects_empty_slash_command_name`

- [ ] **Step 2: 补全全仓结构体字段迁移并跑 `validate_runtime_info` 确认新校验测试 RED**

同步更新：
- `crates/zf-host/src/zpf_host.rs` 中 `^3.0` → `^3.1`（并在不匹配错误提示中提醒重编 `node scripts/build-plugins.mjs`）；
- 9 个 `plugins/zf-runtime-*/zpf.toml` 与测试桩 `^3.1` / `@3.1.0`；
- 全仓所有 `RuntimeInfo`（先机械映射旧 `authenticated`/`account_label` 到 `AuthStatus`；后续 Task 5–7 会逐插件落地真实探测）、`OptionPatch`（`clear_reasoning_effort: false`）、`TurnRequest`（`extra_options_override: Vec::new()`）、`SlashCommandDescriptor`（`aliases: Vec::new()`, `insert_only: false`）。

Run: `cargo test -p zf-host runtime_v3_validation --quiet`
Expected: 新增的 4 条 `runtime_v3_validation` 测试 FAIL（逻辑尚未加入 `validate_runtime_info`）。

- [ ] **Step 3: 实现 `validate_runtime_info` 强校验并确认全仓编译绿**

在 `crates/zf-host/src/runtime_v3_validation.rs` 中补充：
- 校验 `models` 非空 `id` 且无重复；
- 校验每个模型 `default_reasoning_effort` 非空、无首尾空白，且在 `supported_reasoning_efforts` 中按大小写不敏感命中（若 `supported_reasoning_efforts` 为空则 `default_reasoning_effort` 必须为 `None`）；
- 校验 `model.options` 的 `id` 唯一、非空，`OptionKind::Select` 至少 1 个 choice，`current_value` 存在时处于 choice 值集合（或 `Boolean` 时的 `"true"/"false"`），`conflicts_with` 指向已声明同模型 `option_id` 且 `value` 合法；
- 校验 `slash_commands` 去除前导 `/` 后非空。

- [ ] **Step 4: 验证 `zf-host` 单测与全仓 `cargo check --workspace` 全绿**

Run: `cargo test -p zf-host --quiet && cargo check --workspace`
Expected: PASS（0 errors，30 个 crate 全部通过编译）。

- [ ] **Step 5: 提交 Task 3**

```bash
git add contracts/zeroflow.wit crates/ plugins/ apps/desktop/src-tauri/
git commit -m "feat(contracts): 升级 zeroflow:runtime@3.1.0 强类型契约并补齐全仓校验对齐"
```

---

### Task 4: 共享运行时底座升级——指纹探测缓存、本地 Markdown 命令扫描与 ACP 静止态增强（`zf-runtime-kit`）

**Files:**
- Create: `crates/zf-runtime-kit/src/probe_cache.rs`
- Create: `crates/zf-runtime-kit/src/command_scan.rs`
- Modify: `crates/zf-runtime-kit/src/lib.rs`
- Modify: `crates/zf-runtime-kit/src/acp.rs:1720-2145`
- Modify: `crates/zf-runtime-kit/src/acp_modes.rs:460-540`
- Modify: `crates/zf-runtime-kit/src/acp_subagent.rs:445-505`
- Modify: `crates/zf-runtime-kit/src/acp_v3.rs:490-570, 725-795, 1980-2040`
- Modify: `crates/zf-runtime-kit/src/acp_v3_tests.rs`
- Test: `probe_cache.rs`、`command_scan.rs`、`acp_v3_tests.rs`

**Interfaces:**
- Consumes: Task 3（`zeroflow:runtime@3.1.0`）
- Produces:
  - `zf_runtime_kit::probe_cache::{BinaryFingerprint, ProbeCacheStore, fingerprint_binary}`
  - `zf_runtime_kit::command_scan::{CommandScanRoot, scan_markdown_commands, classify_slash_command_kind, detect_insert_only_template}`
  - `zf_runtime_kit::acp::{probe_acp_catalog_with_cwd, probe_acp_commands, extract_context_window}`（保留 `probe_acp_catalog` 委托 `probe_acp_catalog_with_cwd(..., None, true)`）

- [ ] **Step 1: 为 `probe_cache`、`command_scan` 与 ACP 静止态 `cwd` + `configOptions` + `clear_reasoning_effort` 编写失败单测（TDD RED）**

1. `probe_cache.rs` 测试：同一二进制文件二次读取命中缓存；修改文件字节后指纹变更自动失效；损坏缓存 JSON 自动忽略不报错；
2. `command_scan.rs` 测试：递归扫描项目/用户目录（支持 `sub/review.md -> sub:review`）、解析 frontmatter `description` / `argument-hint` / `aliases: [rv, rev]`、正文含 `{{target}}` 或 `$ARGUMENTS` 自动置 `insert_only = true`、项目级覆写用户级同名命令、跳过超大文件（`>256KB`）与 `.git`/`node_modules`；`classify_slash_command_kind` 将 `mcp__srv__prompt` 与 `source=Some("mcp")` 标为 `"mcp_prompt"`；
3. `acp_v3_tests.rs` 测试：
   - 模拟 ACP 二进制在 `initialize` 已返回非空模型+权限、`session/new` 后推送 `available_commands_update`（含普通命令与 `mcp:github:pr`）与 `configOptions`（含 `category: "speed"`），验证 `probe_acp_catalog_with_cwd(..., Some(&ws), true)` 仍进入 `session/new`（传 `cwd: ws` 且 `mcpServers: []`）、采集全部命令与 `ModelDescriptor.options`、提取 `contextWindow`；
   - 验证 `AcpWarmSession::update_options` 收到 `clear_reasoning_effort: true` 时正确处理，且 `start_turn` 收到 `extra_options_override` 时在 `session/prompt` 前原子调用 `session/set_config_option`。

- [ ] **Step 2: 运行测试确认 RED**

Run: `cargo test -p zf-runtime-kit --quiet`
Expected: FAIL（新模块与增强行为未实现）。

- [ ] **Step 3: 实现 `probe_cache.rs`、`command_scan.rs` 与 ACP 增强**

1. `probe_cache.rs`：以 `(binary_path, file_size, mtime_nanos, schema_ver, scope_key)` 计算哈希键，原子写（临时文件 + `rename`）到 `std::env::temp_dir().join("zeroflow-probe-cache-v2")`，TTL 默认 60s（可配置）。
2. `command_scan.rs`：纯 Rust frontmatter 解析（不引入新依赖），遍历深度上限 4，记录 `canonicalize` 集合防软链循环；支持 `aliases` 与 `insert_only` 自动检测。
3. `acp.rs` & `acp_modes.rs` & `acp_subagent.rs`：
   - 新增 `probe_acp_catalog_with_cwd(binary, args, env, cwd: Option<&Path>, collect_commands: bool)` 与 `probe_acp_commands`；
   - `session/new` 请求显式传 `cwd`（有则用之，无则 `temp_dir`）与 `mcpServers: []`；当 `models.is_empty() || permission_modes.is_empty() || collect_commands` 时必进 `session/new` 并在收集后发 `session/delete`；
   - `extract_context_window` 支持 `contextWindow`、`context_window`、`maxContextTokens`、`max_context_tokens`、`_meta.totalContextTokens`、`_meta.contextWindow`；
   - 提取 `configOptions` 中除 `model`/`mode`/`thought_level|effort|reasoning` 之外的合法项构建 `Vec<OptionDescriptor>` 挂入各 `ModelDescriptor.options`；
   - `parse_available_commands_update` 填充 `aliases`、`insert_only` 并用 `classify_slash_command_kind` 标注 `"mcp_prompt"`。
4. `acp_v3.rs`：`update_options` 处理 `patch.clear_reasoning_effort`（按 ACP 配置选项默认重置或返回 `RequiresRestart`）；`start_turn` 在发 `session/prompt` 前按序同步 `turn.extra_options_override`（剥离 `__zf_*`）。

- [ ] **Step 4: 运行 `zf-runtime-kit` 全部单测确认 PASS**

Run: `cargo test -p zf-runtime-kit --quiet`
Expected: PASS，全部测试通过。

- [ ] **Step 5: 提交 Task 4**

```bash
git add crates/zf-runtime-kit/src/
git commit -m "feat(runtime-kit): 新增共享探测缓存、本地命令扫描与 ACP 静止态能力增强"
```

---

### Task 5: Claude Code 拆模块（清债 #2）+ Claude / CodeBuddy 真实探测、`fastMode` 与命令补齐

**Files:**
- Delete & Split: `plugins/zf-runtime-claude/src/session_v3.rs` → `plugins/zf-runtime-claude/src/session_v3/{mod.rs, core.rs, protocol.rs}`
- Modify: `plugins/zf-runtime-claude/src/lib.rs`
- Modify: `plugins/zf-runtime-claude/src/tests_v3.rs`
- Modify: `plugins/zf-runtime-codebuddy/src/{lib.rs, session_v3.rs, tests_v3.rs}`

**Interfaces:**
- Consumes: Task 3（`runtime@3.1.0`）、Task 4（`command_scan`、`probe_acp_commands`、`classify_slash_command_kind`）
- Produces:
  - Claude 3 个清晰子模块（单文件均 ≤ 1,100 行）、真实 `AuthStatus`、`fast_mode` 真实探测与热切、`clear_reasoning_effort`、`.claude/commands` 扫描与 `mcp_prompt` 归类
  - CodeBuddy 移除 `|| true` 思考能力虚标、修复丢弃 `cat.slash_commands` Bug、真实 `probe_commands(cwd)`、流内 `CommandsUpdated`、诚实 `AuthStatus`、`clear_reasoning_effort` 与 `extra_options`

- [ ] **Step 1: 为 Claude 与 CodeBuddy 新增失败回归测试（TDD RED）**

1. `plugins/zf-runtime-claude/src/tests_v3.rs`：
   - `claude_probe_exposes_fast_mode_option_only_when_initialize_declares_it`
   - `claude_update_options_handles_clear_reasoning_effort_and_fast_mode_live`
   - `claude_probe_commands_merges_local_dot_claude_commands_and_classifies_mcp_prompts`
   - `claude_auth_status_distinguishes_authenticated_unauthenticated_and_unknown`
2. `plugins/zf-runtime-codebuddy/src/tests_v3.rs`：
   - `codebuddy_does_not_fabricate_reasoning_effort_when_probe_models_empty`
   - `codebuddy_probe_commands_returns_acp_and_local_commands_instead_of_empty`
   - `codebuddy_auth_status_reports_unknown_without_credentials`
   - `codebuddy_session_emits_commands_updated_and_handles_clear_reasoning_effort`

- [ ] **Step 2: 运行两个插件单测确认新用例 RED**

Run: `cargo test -p zf-runtime-claude -p zf-runtime-codebuddy --quiet`
Expected: FAIL。

- [ ] **Step 3: 拆分 Claude `session_v3/` 并实现 Claude 与 CodeBuddy 二期升级**

1. 将 `plugins/zf-runtime-claude/src/session_v3.rs` 拆分为：
   - `session_v3/core.rs`（`PendingControlRpc`、`ActiveTurnState`、`ClaudeWarmCore`、权限/模型/思考等级/`fastMode` 热切、优雅关停）
   - `session_v3/protocol.rs`（`extract_context_usage`、`handle_inbound_control_request`、`handle_stdout_json_line`、`mcp_prompt` 归类）
   - `session_v3/mod.rs`（`ClaudeWarmSession`、`AgentSessionResource`、`prepare_passive_probe_stage`、单测构造器）
2. Claude `lib.rs` & `session_v3/`：
   - `initialize` 解析 `fastMode` / `availableOptions` 若真实支持则挂 `OptionDescriptor { id: "fast_mode", label: "Fast mode", kind: Boolean, role: Speed, ... }`；解析模型对象 `contextWindow`/`maxContextTokens` 优先于 `[1m]`/`200_000` 回退；
   - `auth_status`：显式 `loggedIn: false` 且无 API Key 返回 `AuthState::Unauthenticated`（`login_hint: Some("claude login".into())`），CLI 探测异常/超时且无 Key 返回 `AuthState::Unknown`；
   - `update_options` 支持 `clear_reasoning_effort: true`（调 `apply_flag_settings { effortLevel: null }`，不支持则返回 `RequiresRestart`）与 `fast_mode` 布尔值转换（传 `Value::Bool`，不再全转字符串！）；`start_turn` 同步 `extra_options_override`；
   - `probe_commands(cwd)` 合并 `probe_control_init(cwd)` 与 `scan_markdown_commands([<cwd>/.claude/commands, ~/.claude/commands])` 去重，并对 `mcp__*` 归类 `"mcp_prompt"`。
3. CodeBuddy `lib.rs` & `session_v3.rs`：
   - 移除 `cat.supports_reasoning_effort || true` 虚标，改为 `cat.models.iter().any(|m| !m.supported_reasoning_efforts.is_empty())`；
   - `probe_with_config` 保留 `cat.slash_commands`；`probe_commands(cwd)` 调 `probe_acp_commands` + `scan_markdown_commands([<cwd>/.codebuddy/commands, ~/.codebuddy/commands])`；
   - 只读检查 `CODEBUDDY_API_KEY` / 本地凭据路径，无确定证据报 `AuthState::Unknown`（`login_hint: Some("codebuddy login".into())`）；
   - `session_v3.rs` 解析初始化命令列表发射 `AgentEvent::CommandsUpdated`，并支持 `clear_reasoning_effort` 与 `extra_options`。

- [ ] **Step 4: 运行单测与文件行数护栏校验确认 PASS**

Run: `cargo test -p zf-runtime-claude -p zf-runtime-codebuddy --quiet && node scripts/guardrails.mjs --changed`
Expected: PASS（且 `session_v3/` 每文件均远低于 2,500 行）。

- [ ] **Step 5: 提交 Task 5**

```bash
git add plugins/zf-runtime-claude/ plugins/zf-runtime-codebuddy/
git commit -m "feat(runtime): 拆分 Claude 热会话模块并升级 Claude 与 CodeBuddy 真实探测及命令"
```

---

### Task 6: Codex & Pi 升级 + Pi 异步 Hook 清债（清债 #1）

**Files:**
- Modify: `plugins/zf-runtime-codex/src/{lib.rs, permissions.rs, session_v3.rs, tests_v3.rs}`
- Modify: `plugins/zf-runtime-pi/src/{lib.rs, materialize.rs, session_v3.rs, tests_v3.rs}`

**Interfaces:**
- Consumes: Task 3（`runtime@3.1.0`）、Task 4（`command_scan`、`classify_slash_command_kind`）
- Produces:
  - Codex：`service_tier`（Speed）真实探测与 `turn/start` 透传、`clear_reasoning_effort`、`context_window` 三级回退、`.codex/prompts` 扫描与流内 `CommandsUpdated`、三态 `AuthStatus`
  - Pi：异步 `execFile` + `Promise` 化 `runZfHook`（长审批期不阻塞 Node 事件循环 + 严格 Fail-Closed）、三态 `AuthStatus`、`clear_reasoning_effort`、`.pi/prompts` 扫描与流内 `CommandsUpdated`

- [ ] **Step 1: 为 Codex 与 Pi 编写失败回归测试（TDD RED）**

1. `plugins/zf-runtime-codex/src/tests_v3.rs`：
   - `codex_exposes_service_tier_option_and_passes_on_turn_start`
   - `codex_clear_reasoning_effort_omits_effort_on_next_turn`
   - `codex_probe_commands_includes_local_dot_codex_prompts_and_emits_commands_updated`
   - `codex_context_window_prefers_rpc_then_cache_then_known_family`
2. `plugins/zf-runtime-pi/src/tests_v3.rs`：
   - `pi_hook_extension_async_pre_tool_does_not_block_node_event_loop_and_fails_closed_on_timeout`（构造 1.5s 阻塞假 `zf` 同时在 Node 中起 `setInterval` 心跳计数，断言等待期间心跳正常递增证明事件循环未阻塞，且超时后严格 Fail-Closed 拦截！）
   - `pi_auth_status_checks_rpc_models_and_auth_json_honestly`
   - `pi_probe_commands_merges_local_dot_pi_prompts_and_session_emits_commands_updated`
   - `pi_update_options_supports_clear_reasoning_effort`

- [ ] **Step 2: 运行 Codex & Pi 单测确认新用例 RED**

Run: `cargo test -p zf-runtime-codex -p zf-runtime-pi --quiet`
Expected: FAIL。

- [ ] **Step 3: 实现 Codex 升级与 Pi 异步 Hook + 探测升级**

1. **Codex**：
   - `lib.rs`：`model/list` 若声明 `serviceTier` / `supportedServiceTiers` / `supportsFastMode` 或 `account/read` 表明支持 fast tier，向 `ModelDescriptor.options` 挂 `OptionDescriptor { id: "service_tier", label: "Speed", kind: Select, role: Speed, choices: ["default", "fast"], ... }`；
   - `context_window` 优先读 `model/list` 的 `contextWindow`/`context_window` → `$CODEX_HOME/models_cache.json` → 精确已知家族表（`gpt-5*` / `o3*` / `o4*` / `codex*`，其余未知填 `0`）；
   - `auth`：基于 `account/read` + `OPENAI_API_KEY` 返回 `Authenticated / Unauthenticated(login_hint="codex login") / Unknown`；
   - `probe_commands(cwd)` 合并默认原生命令 + `skills/list(cwd)` + `scan_markdown_commands([<cwd>/.codex/prompts, $CODEX_HOME/prompts])`；
   - `session_v3.rs` & `permissions.rs`：支持 `clear_reasoning_effort: true`（清空内存 `effort` 返回 `ApplyOnNextTurn`）、`extra_options` / `extra_options_override` 中 `service_tier` 透传到 `turn/start`；会话初始化后读取最新命令/技能/MCP Prompts 发射 `AgentEvent::CommandsUpdated`。
2. **Pi**：
   - `materialize.rs`：**将 `import { execFileSync }` 改为 `import { execFile }`**，实现 `async function runZfHook(subcmd, payload, timeoutMs = 5000)`：
     ```js
     function runZfHook(subcmd, payload, timeoutMs = 5000) {
       const bin = process.env.ZF_BIN;
       if (!bin) return Promise.resolve({});
       const isPreTool = subcmd === 'pre-tool';
       const failClosed = () => ({
         decision: 'deny',
         reason: 'ZeroFlow pre-tool hook 执行失败或超时，已按 fail-closed 拦截',
       });
       return new Promise((resolve) => {
         const child = execFile(
           bin,
           ['hook', subcmd],
           {
             encoding: 'utf8',
             timeout: timeoutMs,
             maxBuffer: 4 * 1024 * 1024,
             env: { ...process.env, ZF_RUNTIME: 'pi', ZF_HOOK_FORMAT: 'flat' },
           },
           (err, stdoutRaw) => {
             const stdout = String(stdoutRaw || '').trim();
             if (!err) {
               if (!stdout) return resolve({});
               try {
                 const parsed = JSON.parse(stdout);
                 return resolve(parsed && typeof parsed === 'object' ? parsed : (isPreTool ? failClosed() : {}));
               } catch {
                 return resolve(isPreTool ? failClosed() : {});
               }
             }
             const timedOutOrKilled = Boolean(err?.killed || err?.code === 'ETIMEDOUT' || err?.signal);
             if (stdout) {
               try {
                 const parsed = JSON.parse(stdout);
                 const decisionAllowed =
                   !isPreTool ||
                   parsed?.decision === 'deny' ||
                   parsed?.decision === 'require_approval' ||
                   (!timedOutOrKilled && parsed?.decision === 'allow');
                 if (parsed && typeof parsed === 'object' && decisionAllowed) {
                   return resolve(parsed);
                 }
               } catch {}
             }
             resolve(isPreTool ? failClosed() : {});
           }
         );
         try {
           child.stdin?.end(JSON.stringify(payload ?? {}));
         } catch {}
       });
     }
     ```
     在 `tool_call`、`tool_result`、`session_start`、`session_before_compact` 4 处全部补齐 `await runZfHook(...)`！
   - `lib.rs`：只读检查 `~/.pi/agent/auth.json` + 常见 Provider API Key + 被动 RPC `get_available_models` 非空状态判定三态 `AuthStatus`（空凭据且模型为空判 `Unauthenticated` + `login_hint: "pi login"`，无法确认判 `Unknown`）；`probe_commands(cwd)` 合并 `get_commands` 与 `scan_markdown_commands([<cwd>/.pi/prompts, ~/.pi/agent/prompts])`；
   - `session_v3.rs`：支持 `clear_reasoning_effort`（重置为模型默认或返回 `RequiresRestart`）；会话打开后调用 `get_commands` 发射 `AgentEvent::CommandsUpdated`（分类 `mcp_prompt`）。

- [ ] **Step 4: 运行 Codex & Pi 全部单测确认 PASS**

Run: `cargo test -p zf-runtime-codex -p zf-runtime-pi --quiet`
Expected: PASS，全部测试通过。

- [ ] **Step 5: 提交 Task 6**

```bash
git add plugins/zf-runtime-codex/ plugins/zf-runtime-pi/
git commit -m "feat(runtime): 升级 Codex 与 Pi 探测命令并将 Pi Hook 改为异步非阻塞"
```

---

### Task 7: 其余 5 个 ACP 运行时插件全面升级（OpenCode、Agy、Qoder、DSH、Grok Build）

**Files:**
- Modify: `plugins/zf-runtime-opencode/src/{lib.rs, v3_session.rs}`（接入共享 `probe_cache`、真实 `AuthStatus`、`probe_commands` 合并 ACP、本地缓存 `context_window`、`clear_reasoning_effort` & `extra_options`）
- Modify: `plugins/zf-runtime-agy/src/lib.rs`（删硬编码 5 档思考等级、接 `probe_acp_commands`、诚实 `AuthStatus`）
- Modify: `plugins/zf-runtime-qoder/src/lib.rs`（接 `probe_acp_commands`、诚实 `AuthStatus`）
- Modify: `plugins/zf-runtime-dsh/src/lib.rs`（接 `probe_acp_commands`、诚实 `AuthStatus`）
- Modify: `plugins/zf-runtime-grok-build/src/lib.rs`（接 `probe_acp_commands`、诚实 `AuthStatus`）
- Test: 5 个插件的 `#[cfg(test)]` 回归测试

**Interfaces:**
- Consumes: Task 3（`runtime@3.1.0`）、Task 4（`probe_cache`、`command_scan`、`probe_acp_catalog_with_cwd`、`probe_acp_commands`）
- Produces: 全部 9/9 运行时插件 100% 完成二期真实探测、诚实三态认证与非空 `probe_commands(cwd)`

- [ ] **Step 1: 为 5 个插件分别编写失败回归测试（TDD RED）**

1. `opencode`：`opencode_auth_status_reads_auth_json_and_env_honestly`、`opencode_probe_commands_merges_local_and_acp_commands`、`opencode_oneshot_handles_clear_reasoning_effort`
2. `agy`：`agy_cli_fallback_does_not_hardcode_five_efforts`、`agy_probe_commands_uses_acp_instead_of_empty`、`agy_auth_status_reports_unknown_when_unverifiable`
3. `qoder` / `dsh` / `grok-build`：各增一条验证 `probe_commands(Some(cwd))` 走 ACP 返回命令而非空列表，以及无凭据/有 `XAI_API_KEY` 时的三态 `AuthStatus` 测试。

- [ ] **Step 2: 运行 5 插件测试确认新用例 RED**

Run: `cargo test -p zf-runtime-opencode -p zf-runtime-agy -p zf-runtime-qoder -p zf-runtime-dsh -p zf-runtime-grok-build --quiet`
Expected: FAIL。

- [ ] **Step 3: 实现 5 个插件升级**

1. `opencode`：
   - 删本地重复缓存逻辑，改用 `zf_runtime_kit::probe_cache`；
   - 只读解析 `$XDG_DATA_HOME/opencode/auth.json` / `$OPENCODE_CONFIG_DIR/auth.json` 与 Provider API Key 判定三态 `AuthStatus`（空 JSON 且无 Key 报 `Unauthenticated` + `login_hint: "opencode auth login"`，否则有凭据报 `Authenticated` 附 provider 标签，文件缺失无 Key 报 `Unknown`）；
   - `probe_commands(cwd)` 合并 `scan_opencode_commands(cwd)` + `probe_acp_commands(cwd)`；
   - 优先从 ACP 元数据与本地 OpenCode 模型缓存读 `context_window`，否则填 `0`；
   - `OneShotCli` 支持 `clear_reasoning_effort` 与 `extra_options_override`。
2. `agy`：
   - 删除 `agy models` 解析时硬编码 `["low","medium","high","xhigh","max"]`，留空交由第 1 节折叠引擎从真实变体后缀推导，ACP 路径则如实读取 `configOptions`；
   - `probe_commands(cwd)` 调 `probe_acp_commands(cwd)` + 本地 `.agy/commands` 扫描；
   - 只读检查本地凭据/环境变量，无法确认报 `AuthState::Unknown`。
3. `qoder` / `dsh` / `grok-build`：
   - `probe_commands(cwd)` 全部接入 `probe_acp_commands(cwd)` + 对应本地命令目录扫描；
   - `grok-build` 检查 `XAI_API_KEY` / `~/.grok/`（无凭据报 `Unauthenticated` 或 `Unknown`），`qoder` / `dsh` 检查各自只读凭据路径与环境变量，不可离线判定时诚实报 `AuthState::Unknown`；
   - 均复用增强后共享 ACP 填充 `ModelDescriptor.options` 与 `context_window`。

- [ ] **Step 4: 运行 5 插件单测确认全绿**

Run: `cargo test -p zf-runtime-opencode -p zf-runtime-agy -p zf-runtime-qoder -p zf-runtime-dsh -p zf-runtime-grok-build --quiet`
Expected: PASS。

- [ ] **Step 5: 提交 Task 7**

```bash
git add plugins/zf-runtime-opencode/ plugins/zf-runtime-agy/ plugins/zf-runtime-qoder/ plugins/zf-runtime-dsh/ plugins/zf-runtime-grok-build/
git commit -m "feat(runtime): 升级 OpenCode/Agy/Qoder/DSH/GrokBuild 探测、认证态与斜杠命令"
```

---

### Task 8: 编排层核心闭环 + 统一 `WorkflowPhysicalLock`（清债 #3）

**Files:**
- Create: `crates/zf-orchestrator/src/physical_lock.rs`
- Modify: `crates/zf-orchestrator/src/lib.rs`
- Modify: `crates/zf-orchestrator/src/ipc_handler.rs:365-405`
- Modify: `crates/zf-orchestrator/src/session_binding.rs:570-615`
- Modify: `crates/zf-orchestrator/src/orchestrator_runtime_v3.rs:110-210`
- Modify: `crates/zf-orchestrator/src/orchestrator.rs`（PlainChat 作用域拦截与 `/compact` 守卫、Steer `/` 拦截、`extra_options` 透传、`CommandsUpdated`/`OptionsUpdated` 事件回调、调用共享 `build_workflow_physical_lock`——注意保持或低于 15,057 行棘轮！）
- Modify: `crates/zf-orchestrator/src/execenv/exec_spec_builder.rs:215-240`
- Test: `crates/zf-orchestrator/src/physical_lock.rs`、`crates/zf-orchestrator/src/orchestrator_runtime_v3_tests.rs`

**Interfaces:**
- Consumes: Task 1（`reasoning` / `model_catalog` / `slash_policy`）、Task 2（`model_option_preferences` / `flows.extra_options`）、Task 3（`runtime@3.1.0`）
- Produces:
  - `zf_orchestrator::physical_lock::build_workflow_physical_lock(...) -> WorkflowPhysicalLock`
  - `zf_orchestrator::session_binding::reconcile_model_effort_and_options(...)`
  - `zf_orchestrator::RuntimeMetadataCallbacks { on_commands_updated, on_options_updated }`（供 `zf-workbench` 订阅热更新缓存并广播前端）

- [ ] **Step 1: 编写 5 组失败回归测试（TDD RED）**

1. `physical_lock::tests::node_cap_higher_than_tools_policy_is_strictly_narrowed`：验证当 `caps.write_scope = Workspace` 但 `tools_policy.allow_file_write = false`、或 `caps.shell_mode = Full` 但 `tools_policy.allow_shell = false` 时，`build_workflow_physical_lock` 产出 `readonly_role = true`、`effective_shell_mode = Some(ShellMode::ZfOnly)`、`allow_shell = false`，`ipc_handler` 与 `orchestrator` 两条路径 100% 一致；
2. `plain_chat_rejects_workflow_commands_and_guards_compact_without_native_session`：在 PlainChat 发 `/dispatch`、`/rework`、未声明原生的 `/status` 返回受控错误不调 Runtime；发 `/compact` 在无原生会话时返回友好提示；若 Runtime 声明了原生 `/status` 则放行透传；
3. `steer_followup_rejects_slash_commands_on_backend`：`send_orchestrator_followup_with_attachments` 收到 `/compact` 或 `/review` 时直接返回错误，不调用 `steer_turn`；
4. `cross_runtime_switch_restores_model_preference_or_snaps_effort_downward`：先给目标模型存 `model_option_preferences`，切换时优先恢复记忆；无记忆时从 `xhigh` 切到 `[low, medium, high, max]` 自动吸附为 `high`；
5. `event_pump_forwards_commands_updated_and_options_updated_and_threads_extra_options`：验证 `AgentEvent::CommandsUpdated` 与 `AgentEvent::OptionsUpdated` 触发回调；`flows.extra_options` 透传到 `SessionOpenSpec.extra_options` 与 `TurnRequest.extra_options_override` 且剥离 `__zf_*`；`clear_reasoning_effort: true` 正确传递给 `OptionPatch`。

- [ ] **Step 2: 运行测试确认 RED**

Run: `cargo test -p zf-orchestrator physical_lock plain_chat_rejects steer_followup_rejects --quiet`
Expected: FAIL。

- [ ] **Step 3: 实现编排层闭环与 `physical_lock.rs`（注意严控 `orchestrator.rs` 行数不增！）**

1. 新建 `crates/zf-orchestrator/src/physical_lock.rs` 实现 `build_workflow_physical_lock`，将 `ipc_handler.rs:368-399` 与 `orchestrator.rs:11068-11100` 全部替换为调用该共享函数（同步净缩减 `orchestrator.rs` 约 30 行！）；
2. 在 `session_binding.rs` 升级 `sanitize_cross_runtime_options`（优先读 `Store::get_model_option_preference`，其次走 `snap_reasoning_effort`）；
3. 在 `orchestrator_runtime_v3.rs` 的 `update_flow_runtime_options` 支持 `extra_options`（剥离 `__zf_*`）、`clear_reasoning_effort` 透传到 `OptionPatch` 并持久化至 `flows.extra_options_json` + `model_option_preferences`；
4. 在 `orchestrator.rs`：
   - PlainChat 入口调用 `evaluate_plain_chat_slash_scope`（传入当前运行时已知原生命令名集合）与 `/compact` 守卫（辅助函数放进 `orchestrator_runtime_v3.rs` 避免拉长 `orchestrator.rs`）；
   - `send_orchestrator_followup_with_attachments` 与 `spawn_deliver_agent_message` 首行校验 `is_slash_command_input` 拒绝 Steer `/` 命令；
   - 事件泵匹配 `AgentEvent::CommandsUpdated(cmds)` 与 `AgentEvent::OptionsUpdated(opts)` 转发给 `RuntimeMetadataCallbacks`；
   - 从 `flow.extra_options` 过滤真实选项并注入 `SessionOpenSpec.extra_options` 与 `TurnRequest.extra_options_override`。

- [ ] **Step 4: 运行 `zf-orchestrator` 全部单测与护栏确认 PASS**

Run: `cargo test -p zf-orchestrator --quiet && node scripts/guardrails.mjs --changed`
Expected: PASS（0 violations，且 `orchestrator.rs` 行数不超基线）。

- [ ] **Step 5: 提交 Task 8**

```bash
git add crates/zf-orchestrator/
git commit -m "feat(orchestrator): 统一物理锁构造并打通思考吸附、作用域拦截、禁 Steer / 与实时元数据转发"
```

---

### Task 9: 后端 6 面一致——`zf-workbench` / Tauri IPC / 远端 SSH-WSL RPC / `zf-cli`

**Files:**
- Modify: `crates/zf-workbench/src/{protocol.rs, service.rs, protocol_runtime_v3.rs, service_runtime_v3.rs, copilot.rs}`
- Modify: `crates/zf-remote/src/*.rs`（确认远端事件透传 `zeroflow://commands-updated` 与新 DTO 字段）
- Modify: `apps/desktop/src-tauri/src/{commands.rs, lib.rs, remote/mod.rs}`（或对应 remote 事件转发文件）
- Modify: `apps/desktop/src-tauri/tests/desktop_backend_e2e.rs`
- Test: `crates/zf-workbench`、`crates/zf-remote`、`zeroflow-desktop --test desktop_backend_e2e`

**Interfaces:**
- Consumes: Task 2（`model_option_preferences` / `flows.extra_options`）、Task 8（`RuntimeMetadataCallbacks`）
- Produces:
  - `RuntimeInfoDto` 新增 `auth_state: String`, `auth_method: Option<String>`, `login_hint: Option<String>`（保留派生 `authenticated: bool`）
  - `RuntimeView` 映射：`AuthState::Unauthenticated -> status="need_login"`, `AuthState::Unknown -> status="ready" + auth_state="unknown"`
  - `FlowRuntimeOptionsResultDto` 新增 `extra_options: BTreeMap<String, String>` 与可选 `options: Option<Vec<OptionDescriptorDto>>`
  - RPC / Tauri 命令：`list_model_option_preferences(runtime_id?: string)`、扩展 `update_flow_runtime_options`（写 `extra_options` + `model_option_preferences`）
  - 宿主事件：`zeroflow://commands-updated` `{ flow_id, workspace_id, runtime_id, commands: Vec<SlashCommandDto> }`，并合并刷新后端 `(workspace_id, runtime_id)` 命令缓存（保留活会话 `mcp_prompt`）

- [ ] **Step 1: 在 `protocol_runtime_v3.rs` 与 `desktop_backend_e2e.rs` 编写失败集成测试（TDD RED）**

1. `protocol_runtime_v3.rs`：
   - `rpc_update_flow_runtime_options_persists_extra_options_and_model_preference`
   - `rpc_list_model_option_preferences_returns_saved_entries`
   - `runtime_info_dto_maps_three_auth_states_honestly`
   - `commands_updated_callback_merges_workspace_cache_and_emits_host_event`
2. `desktop_backend_e2e.rs`：验证 Tauri 命令与远端 JSON-RPC 均可读写 `extra_options`、`model_option_preferences` 并接收 `zeroflow://commands-updated`。

- [ ] **Step 2: 运行测试确认 RED**

Run: `cargo test -p zf-workbench protocol_runtime_v3 --quiet`
Expected: FAIL。

- [ ] **Step 3: 实现 `zf-workbench`、`zf-remote` 与 `src-tauri` 完整对齐**

1. 在 `service_runtime_v3.rs` & `service.rs`：
   - 更新 `RuntimeInfoDto` / `RuntimeView` 映射三态认证与 `SlashCommandDto`（补 `aliases`、`insert_only`）；
   - 更新 `svc_update_flow_runtime_options` 透传 `extra_options`、`clear_reasoning_effort` 并落库 `model_option_preferences`，返回最新 `extra_options`；
   - 新增 `svc_list_model_option_preferences(runtime_id: Option<&str>)`；
   - 向 `Orchestrator` 注入 `RuntimeMetadataCallbacks`：
     - 收到 `CommandsUpdated` 时合并写入 `runtime_commands_cache`（保留活会话发现的 `mcp_prompt` 与动态命令，刷新 TTL）并 emit `zeroflow://commands-updated`；
     - 收到 `OptionsUpdated` 时 emit `zeroflow://runtime-options-updated` 携带 `options`；
2. 在 `protocol_runtime_v3.rs`、`apps/desktop/src-tauri/src/{commands.rs, lib.rs}` 与远端事件转发器注册 `list_model_option_preferences` 与 `zeroflow://commands-updated`（控制 `commands.rs` 新增 ≤ 15 行，不突破棘轮！必要时将新增命令包装放独立模块 `src-tauri/src/commands_runtime_v3.rs`）。
3. 核查 `copilot.rs` 与 `zf-bot/src/executor.rs` 同步 `extra_options` 与 `AuthStatus` 零编译错误。

- [ ] **Step 4: 运行后端与桌面 E2E 测试确认 PASS**

Run: `cargo test -p zf-workbench -p zf-remote -p zf-bot -p zf-cli --quiet && cargo test -p zeroflow-desktop --test desktop_backend_e2e --quiet && node scripts/guardrails.mjs --changed`
Expected: PASS。

- [ ] **Step 5: 提交 Task 9**

```bash
git add crates/zf-workbench/ crates/zf-remote/ crates/zf-bot/ crates/zf-cli/ apps/desktop/src-tauri/
git commit -m "feat(workbench): 打通三态认证、模型偏好、extra_options 与 commands-updated 全栈 RPC"
```

---

### Task 10: 前端契约、纯逻辑折叠与排序、实时事件流与双语词典（`apps/desktop` 逻辑层）

**Files:**
- Create: `apps/desktop/src/utils/modelCatalogFold.ts`
- Create: `apps/desktop/tests/modelCatalogFold.test.ts`
- Create: `apps/desktop/tests/composerSlashSearch.test.ts`
- Modify: `apps/desktop/src/{runtimeV3Types.ts, types.ts, api.ts, hostApi.ts, App.tsx}`
- Modify: `apps/desktop/src/utils/runtimeDisplay.ts`
- Modify: `apps/desktop/src/components/chat/{composerSlashSearch.ts, flowSessionStore.ts}`
- Modify: `apps/desktop/src/preview/localPreviewRpc.ts`
- Modify: `apps/desktop/src/i18n/messages/{zh-Hans.ts, en.ts}`

**Interfaces:**
- Consumes: Task 9（后端 DTO 字段与 `zeroflow://commands-updated` / `list_model_option_preferences`）
- Produces:
  - `apps/desktop/src/utils/modelCatalogFold.ts`: `effortRank`, `sortEffortsByRank`, `snapReasoningEffort`, `canonicalModelMemoryKey`, `foldRuntimeModels`, `resolveFoldedModelSelection`, `stripSyntheticExtraOptions`, `formatContextWindowLabel`
  - `apps/desktop/src/components/chat/composerSlashSearch.ts`: 支持 `flowScope: "plain" | "workflow"`、5 组（含 `mcp_prompt`）、`aliases` 检索、4 级同名让权与 `insertOnly`/`{{slot}}` 解析（`findFirstTemplateSlotRange`）
  - `apps/desktop/src/components/chat/flowSessionStore.ts`: `applyRuntimeCommandsUpdated`, `useLiveRuntimeCommands`, `applyFlowDynamicOptions`

- [ ] **Step 1: 编写纯逻辑与 Store 失败单测（TDD RED）**

1. `apps/desktop/tests/modelCatalogFold.test.ts`：
   - 验证 10 级排序、向下偏向吸附（`xhigh` → `high`）、规范 `modelId` 过滤 `default`/`auto`；
   - 验证 `[1m]`、`-thinking-*`、`-fast` 折叠、孤立 `[1m]` 不折叠、日期快照归组、`resolveFoldedModelSelection` 还原真实 `model_id`、`stripSyntheticExtraOptions` 与 `formatContextWindowLabel(0) === null` / `formatContextWindowLabel(1_000_000) === "1M"` / `formatContextWindowLabel(200_000) === "200K"`。
2. `apps/desktop/tests/composerSlashSearch.test.ts`：
   - 验证 `flowScope === "plain"` 时隐藏 `/status`/`/dispatch`/`/recover`/`/rework`/`/diff`；但若 `providerCommands` 原生声明 `/status` 则作为 `provider` 分组出现；
   - 验证 4 级同名去重：`builtin > provider > mcp_prompt/skill > plugin`（同名 `plugin` 绝不覆盖 `provider` 的 `/compact` 或 `/review`）；
   - 验证 `aliases` 检索命中、`mcp_prompt` 独立分组、`findFirstTemplateSlotRange("/review {{file}} --focus {{area}}")` 精确返回首个 `{{file}}` 起止偏移。
3. 在 `apps/desktop/tests/flowSessionStore.test.ts` 追加 `applyRuntimeCommandsUpdated` 按 `${hostId}::${workspaceId}::${runtimeId}` 隔离存储与 `applyFlowDynamicOptions` 测试。

- [ ] **Step 2: 运行前端单测确认 RED**

Run: `cd apps/desktop && bun test tests/modelCatalogFold.test.ts tests/composerSlashSearch.test.ts tests/flowSessionStore.test.ts`
Expected: FAIL。

- [ ] **Step 3: 实现前端契约、纯函数、Store 事件订阅与双语词典**

1. 更新 `runtimeV3Types.ts` & `types.ts`：新增 `AuthState = "authenticated" | "unauthenticated" | "unknown"`、`ModelOptionPreferenceRecord`、`RuntimeCommandsUpdatedPayload`、`SlashCommandDescriptor.{aliases, insert_only}`、`RuntimeInfo/RuntimeView.{auth_state, auth_method, login_hint}`、`FlowRecord.extra_options`、`FlowRuntimeOptionsResult.{extra_options, options}`；
2. 更新 `api.ts` / `hostApi.ts` / `localPreviewRpc.ts` 接入 `listModelOptionPreferences`；
3. 实现 `apps/desktop/src/utils/modelCatalogFold.ts`（与 Rust `zf-contracts` 规则 100% 同构）；
4. 升级 `composerSlashSearch.ts`（增加 `flowScope`、`mcp_prompt` 分组、`aliases` 搜索、4 级去重让权、导出 `isRuntimeNativeSlashCommand` 与 `findFirstTemplateSlotRange`）；
5. 升级 `flowSessionStore.ts` 与 `App.tsx`：监听 `zeroflow://commands-updated` 与 `zeroflow://runtime-options-updated`（含 `extra_options` 与动态 `options`），按 `${hostId}::${workspaceId}::${runtimeId}` 维护实时命令流；
6. 在 `zh-Hans.ts` 与 `en.ts` 同步新增简洁克制的双语键（如认证待验证、上下文档位、速度档、MCP 提示分组、快照版本、排队斜杠禁插入提示，零感叹号/Emoji）。

- [ ] **Step 4: 运行前端单测、类型检查与静态护栏确认 PASS**

Run: `cd apps/desktop && bun test && npx tsc --noEmit && cd ../.. && node scripts/guardrails.mjs --changed`
Expected: PASS（0 errors，0 guardrail violations）。

- [ ] **Step 5: 提交 Task 10**

```bash
git add apps/desktop/src/ apps/desktop/tests/
git commit -m "feat(desktop): 落地模型折叠与思考谱系纯引擎、5 组斜杠策略及实时命令流订阅"
```

---

### Task 11: 沉静克制桌面端 UI、高仿真预览、插件重编与全量四象限收口验收

**Files:**
- Create: `apps/desktop/src/components/chat/ModelOptionPopover.tsx`
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`（抽离三栏模型浮层至 `ModelOptionPopover.tsx` 显著瘦身；接通 `insertOnly`/`{{slot}}` 自动反选、5 组 `/` 菜单、排队 `/` 禁 Steer 按钮、`extraOptions` 回调）
- Modify: `apps/desktop/src/views/PlainChatView.tsx`（传 `flowScope="plain"`、修正执行优先级 `builtin > provider/mcp_prompt/skill > plugin`、切换模型/思考/选项即时调 `updateFlowRuntimeOptions` 落盘与热切、订阅实时 `commands-updated`、恢复模型偏好、补齐 `handlePromoteQueuedToSteer` `/` 门控）
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`（传 `flowScope="workflow"`、同步修正执行优先级、即时落盘热切、实时 `commands-updated`、补齐 `handlePromoteQueuedToSteer` `/` 门控）
- Modify: `apps/desktop/src/views/RuntimesView.tsx`（展示三态认证「待验证」+ `login_hint`）
- Modify: `apps/desktop/src/styles/runtime-v3.css`（克制样式，零 `#hex`、零 `transition: all`、字号 ≥ 11px）
- Modify: `apps/desktop/src/preview/{mockRuntimeV3Fixtures.ts, mockBackend.ts}`（覆盖 `[1m]` 变体折叠、Claude `fast_mode`、Codex `service_tier`、OpenCode `unverified` 三态认证、`mcp_prompt` 与实时 `commands-updated`、模型偏好记忆、PlainChat 工作流命令拦截与排队 `/` 禁 Steer）
- Modify: `.agents/skills/verify-desktop-ui/references/features/{flow-session-and-streaming.md, settings-and-assets.md}`（同步 Feature Map 验收点）

**Interfaces:**
- Consumes: Task 10 全部纯引擎、类型、API 与 `flowSessionStore`
- Produces: 完整用户可见桌面端二期体验 + 浏览器高仿真预览闭环 + 重编后的 13 个 `target/zf-plugins/` 动态库

- [ ] **Step 1: 创建 `ModelOptionPopover.tsx` 并接入 `ChatComposer.tsx`（同步瘦身）**

实现 `ModelOptionPopover.tsx`（Portal + `modalStack`）：
- 左栏运行时列表：三态认证点（`ready` / `need_login` / `unverified`）+ 悬停 `account_label` / `login_hint`；
- 中栏折叠后模型列表：展示干净主模型 + 右侧 `.zf-tabular` `context_window`（`0` 不显示）+ 可展开日期快照子行；
- 右栏能力驱动属性：
  - 按 10 级升序展示 `Default` + 模型真实思考档位；
  - 渲染 `ModelDescriptor.options`（含折叠上下文 `[1m]`、`role="speed"` 布尔开关或分段选择、ACP `configOptions`），遵循 `conflicts_with` 互斥提示/自动解除冲突与 `idle_only` 运行中禁切提示；无动态选项时不渲染空块；
  - 选中模型时优先回显该模型 `modelOptionPreferences` 记忆值，无记忆时按 `snapReasoningEffort` 吸附，并即时触发 `onCommitRuntimeOptions`（调用 `updateFlowRuntimeOptions`）。

在 `ChatComposer.tsx`：
- 替换为 `<ModelOptionPopover ... />`；
- `/` 菜单升级为 5 组（`builtin` / `provider` / `mcp_prompt` / `skill` / `plugin`）；
- 选中 `insertOnly` 或含 `{{slot}}` 的命令时写入输入框并调用 `textarea.setSelectionRange(start, end)` 反选首个槽位；
- 排队托盘中对 `isSlashCommandText(item.text)` 禁用「立即插入」按钮并展示悬停提示。

- [ ] **Step 2: 接入 `PlainChatView.tsx`、`FlowDetailView.tsx`、`RuntimesView.tsx` 与 `runtime-v3.css`**

1. `PlainChatView.tsx` & `FlowDetailView.tsx`：
   - 接入 `useLiveRuntimeCommands(hostId, workspaceId, runtimeChoice)` 与初始 `probeRuntimeCommands` 合并；
   - 拉取并缓存 `listModelOptionPreferences()`；
   - 修正 `onExecuteSlash` 顺序：`作用域内 builtin` → `Runtime 原生/mcp_prompt/skill`（直透后端）→ `pluginCommands`；
   - `handlePromoteQueuedToSteer` 拦截 `/` 命令直接提示返回；
   - 切换模型/思考等级/动态选项时立即调用 `hostApi.updateFlowRuntimeOptions` 并同步 `flowSessionStore`；
2. `RuntimesView.tsx`：为 `auth_state === "unknown"` 展示柔和「待验证」标识与 `login_hint`（无红灯误报）。

- [ ] **Step 3: 升级高仿真预览 `mockRuntimeV3Fixtures.ts` & `mockBackend.ts` 并同步 Feature Map**

在 `mockRuntimeV3Fixtures.ts` 中：
- 给 Claude Code 种子加入 `claude-sonnet-4-6`（200K）+ `claude-sonnet-4-6[1m]`（1M）+ `claude-sonnet-4-6-20250514`（快照）与原生 `fast_mode`（`role: "speed"`, `kind: "boolean"`）选项，及 1 条 `mcp_prompt`（`mcp__github__review_pr` 带 `{{pr_number}}` 槽位）；
- 给 Codex 种子加入 `service_tier`（`role: "speed"`, `kind: "select"`, `["default", "fast"]`）与 400K `context_window`；
- 加入 1 个 `OpenCode`（`auth_state: "unknown"`, `login_hint: "opencode auth login"`）演示三态认证；
- 模拟 `listModelOptionPreferences`、`updateFlowRuntimeOptions` 落盘 `extra_options` + 记忆偏好、PlainChat 发 `/dispatch` 拦截、以及发送消息后发射 `zeroflow://commands-updated`。

- [ ] **Step 4: 全仓构建、插件重编、全量测试与 4 象限浏览器实景验证**

Run:
```bash
node scripts/guardrails.mjs --update-baseline
node scripts/guardrails.mjs
node --test scripts/guardrails.test.mjs scripts/version.test.mjs
cd apps/desktop && npx tsc --noEmit && bun test && npm run build && cd ../..
node scripts/build-plugins.mjs
cargo test -p zf-contracts -p zf-store -p zf-host -p zf-engine -p zf-runtime-kit -p zf-orchestrator -p zf-workbench -p zf-bot -p zf-cli -p zf-remote -p zf-hook-builtin -p zf-runtime-claude -p zf-runtime-codebuddy -p zf-runtime-codex -p zf-runtime-pi -p zf-runtime-opencode -p zf-runtime-agy -p zf-runtime-qoder -p zf-runtime-dsh -p zf-runtime-grok-build --quiet
cargo test -p zeroflow-desktop --test desktop_backend_e2e --quiet
```
并在 `http://localhost:1420` 浏览器高仿真预览下完成亮/暗 × 中/英四象限实景核查（模型折叠、`[1m]` & Speed 开关、思考等级记忆与吸附、5 组 `/` 命令与 `{{slot}}` 反选、PlainChat 隐藏/拦截工作流指令、排队 `/` 禁 Steer、OpenCode 三态认证），验证完毕关闭临时 Vite 进程。

- [ ] **Step 5: 提交 Task 11**

```bash
git add apps/desktop/ .agents/skills/verify-desktop-ui/ scripts/guardrails.baseline.json
git commit -m "feat(desktop): 完成模型变体折叠浮层、5 组斜杠命令与二期高仿真预览闭环"
```
